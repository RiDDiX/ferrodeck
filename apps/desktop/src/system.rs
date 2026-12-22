//! Media keys, headset buttons and the player shown by the system.
use crate::{PlayerWindow, playback::Command};
use std::{
    path::PathBuf,
    sync::{Weak, mpsc::Sender},
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Now {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub seconds: Option<f64>,
    pub art: Option<PathBuf>,
}

// Windows and macOS keep the volume and the running position by themselves.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
pub enum Update {
    Track(Now),
    /// Playing, the position and whether it jumped.
    State(bool, f64, bool),
    Volume(f32),
}

type Commands = Weak<Sender<Command>>;

fn send(commands: &Commands, command: Command) {
    if let Some(tx) = commands.upgrade() {
        let _ = tx.send(command);
    }
}

pub use platform::Controls;
#[cfg(target_os = "linux")]
pub use platform::has_tray;

/// MPRIS 2.2. https://specifications.freedesktop.org/mpris-spec/latest/
#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use super::*;
    use std::{
        collections::HashMap,
        sync::mpsc::{self, Receiver},
        thread,
        time::Instant,
    };
    use zbus::{
        block_on, blocking, interface,
        object_server::SignalEmitter,
        zvariant::{ObjectPath, Value},
    };

    const PATH: &str = "/org/mpris/MediaPlayer2";

    /// Whether something on this desktop shows tray icons.
    pub fn has_tray() -> bool {
        const HOST: &str = "org.kde.StatusNotifierWatcher";
        blocking::Connection::session()
            .and_then(|bus| {
                let path = "/org/freedesktop/DBus";
                let name = "org.freedesktop.DBus";
                bus.call_method(Some(name), path, Some(name), "NameHasOwner", &HOST)
            })
            .and_then(|reply| reply.body().deserialize())
            .unwrap_or(false)
    }

    /// Without a session bus the thread ends and updates go nowhere.
    pub struct Controls(Sender<Update>);

    impl Controls {
        pub fn new(ui: &slint::Weak<PlayerWindow>, commands: Commands) -> Self {
            let (tx, updates) = mpsc::channel();
            let ui = ui.clone();
            thread::spawn(move || serve(ui, commands, updates));
            Self(tx)
        }

        pub fn send(&self, update: Update) {
            let _ = self.0.send(update);
        }
    }

    struct App(slint::Weak<PlayerWindow>);

    #[interface(name = "org.mpris.MediaPlayer2")]
    impl App {
        fn raise(&self) {
            let _ = self.0.upgrade_in_event_loop(|ui| crate::raise(&ui));
        }
        fn quit(&self) {}
        #[zbus(property)]
        fn can_quit(&self) -> bool {
            false
        }
        #[zbus(property)]
        fn can_raise(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn has_track_list(&self) -> bool {
            false
        }
        #[zbus(property)]
        fn identity(&self) -> &str {
            "FerroDeck"
        }
        #[zbus(property)]
        fn desktop_entry(&self) -> &str {
            "ferrodeck"
        }
        #[zbus(property)]
        fn supported_uri_schemes(&self) -> Vec<String> {
            Vec::new()
        }
        #[zbus(property)]
        fn supported_mime_types(&self) -> Vec<String> {
            Vec::new()
        }
    }

    pub(super) struct Player {
        pub commands: Commands,
        pub ui: slint::Weak<PlayerWindow>,
        pub now: Now,
        pub number: u32,
        pub playing: bool,
        pub position: f64,
        pub since: Instant,
        pub volume: f64,
    }

    impl Player {
        fn send(&self, command: Command) {
            super::send(&self.commands, command);
        }

        fn track(&self) -> ObjectPath<'static> {
            ObjectPath::try_from(if self.now.title.is_empty() {
                "/org/mpris/MediaPlayer2/TrackList/NoTrack".into()
            } else {
                format!("/app/ferrodeck/track/{}", self.number)
            })
            .unwrap()
        }

        pub fn seconds(&self) -> f64 {
            let passed = if self.playing {
                self.since.elapsed().as_secs_f64()
            } else {
                0.
            };
            (self.position + passed).min(self.now.seconds.unwrap_or(f64::INFINITY))
        }
    }

    #[interface(name = "org.mpris.MediaPlayer2.Player")]
    impl Player {
        fn next(&self) {
            self.send(Command::Skip(1));
        }
        fn previous(&self) {
            self.send(Command::Skip(-1));
        }
        fn pause(&self) {
            self.send(Command::Play(false));
        }
        fn play_pause(&self) {
            self.send(Command::Toggle);
        }
        fn stop(&self) {
            self.send(Command::Play(false));
        }
        fn play(&self) {
            self.send(Command::Play(true));
        }
        fn seek(&self, offset: i64) {
            self.send(Command::Jump(self.seconds() + offset as f64 / 1e6));
        }
        fn set_position(&self, track: ObjectPath<'_>, position: i64) {
            // A position for an earlier track arrived too late.
            if track == self.track() && position >= 0 {
                self.send(Command::Jump(position as f64 / 1e6));
            }
        }
        fn open_uri(&self, _uri: String) {}
        #[zbus(signal)]
        async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;
        #[zbus(property)]
        pub fn playback_status(&self) -> &str {
            if self.now.title.is_empty() {
                "Stopped"
            } else if self.playing {
                "Playing"
            } else {
                "Paused"
            }
        }
        #[zbus(property)]
        fn rate(&self) -> f64 {
            1.
        }
        #[zbus(property)]
        fn minimum_rate(&self) -> f64 {
            1.
        }
        #[zbus(property)]
        fn maximum_rate(&self) -> f64 {
            1.
        }
        #[zbus(property)]
        pub fn metadata(&self) -> HashMap<&str, Value<'_>> {
            let now = &self.now;
            let mut data = HashMap::from([("mpris:trackid", Value::new(self.track()))]);
            if let Some(seconds) = now.seconds {
                data.insert("mpris:length", Value::new((seconds * 1e6) as i64));
            }
            if let Some(url) = (now.art.as_ref()).and_then(|p| url::Url::from_file_path(p).ok()) {
                data.insert("mpris:artUrl", Value::new(String::from(url)));
            }
            for (key, text) in [("xesam:title", &now.title), ("xesam:album", &now.album)] {
                if !text.is_empty() {
                    data.insert(key, Value::new(text.as_str()));
                }
            }
            if !now.artist.is_empty() {
                data.insert("xesam:artist", Value::new(vec![now.artist.as_str()]));
            }
            data
        }
        #[zbus(property)]
        fn volume(&self) -> f64 {
            self.volume
        }
        #[zbus(property)]
        fn set_volume(&self, volume: f64) {
            let volume = volume.clamp(0., 1.) as f32;
            let _ = self.ui.upgrade_in_event_loop(move |ui| {
                ui.set_volume(volume);
                ui.invoke_set_volume(volume);
            });
        }
        #[zbus(property(emits_changed_signal = "false"))]
        fn position(&self) -> i64 {
            (self.seconds() * 1e6) as i64
        }
        #[zbus(property)]
        fn can_go_next(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn can_go_previous(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn can_play(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn can_pause(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn can_seek(&self) -> bool {
            self.now.seconds.is_some()
        }
        #[zbus(property)]
        fn can_control(&self) -> bool {
            true
        }
    }

    fn serve(
        ui: slint::Weak<PlayerWindow>,
        commands: Commands,
        updates: Receiver<Update>,
    ) -> Option<()> {
        // Appear with the first track.
        let first = updates.recv().ok()?;
        let player = Player {
            commands,
            ui: ui.clone(),
            now: Now::default(),
            number: 0,
            playing: false,
            position: 0.,
            since: Instant::now(),
            volume: 1.,
        };
        let bus = blocking::connection::Builder::session()
            .ok()?
            .serve_at(PATH, App(ui))
            .ok()?
            .serve_at(PATH, player)
            .ok()?
            .build()
            .ok()?;
        // Another copy of the player keeps the short name.
        if bus
            .request_name("org.mpris.MediaPlayer2.ferrodeck")
            .is_err()
        {
            let name = format!(
                "org.mpris.MediaPlayer2.ferrodeck.instance{}",
                std::process::id()
            );
            bus.request_name(name).ok()?;
        }
        let player = bus.object_server().interface::<_, Player>(PATH).ok()?;
        let emitter = player.signal_emitter();
        for update in std::iter::once(first).chain(updates) {
            let mut state = player.get_mut();
            let _ = match update {
                Update::Track(now) => {
                    let length = now.seconds.is_some() != state.now.seconds.is_some();
                    let status = now.title.is_empty() != state.now.title.is_empty();
                    // A cover that arrives later belongs to the same track.
                    let same = Now {
                        art: now.art.clone(),
                        ..state.now.clone()
                    };
                    if same != now {
                        state.number = state.number.wrapping_add(1);
                    }
                    state.now = now;
                    block_on(async {
                        state.metadata_changed(emitter).await?;
                        if length {
                            state.can_seek_changed(emitter).await?;
                        }
                        if status {
                            state.playback_status_changed(emitter).await?;
                        }
                        Ok(())
                    })
                }
                Update::State(playing, position, jumped) => {
                    let status = playing != state.playing;
                    state.playing = playing;
                    state.position = position;
                    state.since = Instant::now();
                    block_on(async {
                        if status {
                            state.playback_status_changed(emitter).await?;
                        }
                        if jumped {
                            Player::seeked(emitter, (position * 1e6) as i64).await?;
                        }
                        Ok(())
                    })
                }
                Update::Volume(volume) => {
                    state.volume = volume.into();
                    block_on(state.volume_changed(emitter))
                }
            } as zbus::Result<()>;
        }
        Some(())
    }

    #[test]
    fn mpris_shows_the_track_and_counts_the_position_itself() {
        let (tx, rx) = mpsc::channel();
        let tx = std::sync::Arc::new(tx);
        let mut player = Player {
            commands: std::sync::Arc::downgrade(&tx),
            ui: Default::default(),
            now: Now::default(),
            number: 7,
            playing: false,
            position: 0.,
            since: Instant::now() - std::time::Duration::from_secs(10),
            volume: 1.,
        };
        assert_eq!(player.playback_status(), "Stopped");
        assert!(player.track().ends_with("NoTrack"));
        player.now = Now {
            title: "T".into(),
            seconds: Some(12.),
            art: Some("/tmp/a b.jpg".into()),
            ..Now::default()
        };
        player.position = 5.;
        assert_eq!(player.position(), 5_000_000);
        assert_eq!(
            player.metadata()["mpris:artUrl"],
            Value::new("file:///tmp/a%20b.jpg")
        );
        player.playing = true;
        assert_eq!(player.position(), 12_000_000);
        player.playing = false;
        player.seek(-2_000_000);
        assert!(matches!(rx.recv(), Ok(Command::Jump(n)) if n == 3.));
        player.set_position(ObjectPath::try_from("/other").unwrap(), 1);
        player.set_position(player.track(), 4_000_000);
        assert!(matches!(rx.recv(), Ok(Command::Jump(n)) if n == 4.));
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod platform {
    use super::*;
    use slint::ComponentHandle;
    use souvlaki::{
        MediaControlEvent as Event, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
        PlatformConfig, SeekDirection,
    };
    use std::{cell::RefCell, time::Duration};

    fn time(seconds: f64) -> Duration {
        Duration::try_from_secs_f64(seconds).unwrap_or_default()
    }

    // The system calls back on the window's thread, and macOS requires it for updates.
    thread_local!(static CONTROLS: RefCell<Option<MediaControls>> = const { RefCell::new(None) });

    pub struct Controls {
        ui: slint::Weak<PlayerWindow>,
        commands: Commands,
    }

    #[cfg(windows)]
    fn window(ui: &PlayerWindow) -> Option<*mut std::ffi::c_void> {
        use slint::winit_030::{WinitWindowAccessor, winit::raw_window_handle::*};
        ui.window()
            .with_winit_window(|window| match window.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as _),
                _ => None,
            })?
    }

    fn attach(ui: &PlayerWindow, commands: &Commands) -> Option<MediaControls> {
        #[cfg(windows)]
        let hwnd = Some(window(ui)?);
        #[cfg(not(windows))]
        let hwnd = None;
        let mut controls = MediaControls::new(PlatformConfig {
            display_name: "FerroDeck",
            dbus_name: "ferrodeck",
            hwnd,
        })
        .ok()?;
        let commands = commands.clone();
        let ui = ui.as_weak();
        controls
            .attach(move |event| {
                let step = |direction, by: Duration| {
                    let by = by.as_secs_f64();
                    Command::Step(if direction == SeekDirection::Forward {
                        by
                    } else {
                        -by
                    })
                };
                let command = match event {
                    Event::Play => Command::Play(true),
                    Event::Pause | Event::Stop => Command::Play(false),
                    Event::Toggle => Command::Toggle,
                    Event::Next => Command::Skip(1),
                    Event::Previous => Command::Skip(-1),
                    Event::Seek(direction) => step(direction, Duration::from_secs(10)),
                    Event::SeekBy(direction, by) => step(direction, by),
                    Event::SetPosition(position) => Command::Jump(position.0.as_secs_f64()),
                    Event::Raise => {
                        let _ = ui.upgrade_in_event_loop(|ui| crate::raise(&ui));
                        return;
                    }
                    _ => return,
                };
                send(&commands, command);
            })
            .ok()?;
        Some(controls)
    }

    impl Controls {
        pub fn new(ui: &slint::Weak<PlayerWindow>, commands: Commands) -> Self {
            Self {
                ui: ui.clone(),
                commands,
            }
        }

        pub fn send(&self, update: Update) {
            let commands = self.commands.clone();
            let _ = self.ui.upgrade_in_event_loop(move |ui| {
                CONTROLS.with_borrow_mut(|controls| {
                    if controls.is_none() {
                        *controls = attach(&ui, &commands);
                    }
                    if let Some(controls) = controls {
                        apply(controls, update);
                    }
                });
            });
        }
    }

    fn apply(controls: &mut MediaControls, update: Update) {
        match update {
            Update::Track(now) => {
                let url = now.art.and_then(|path| {
                    if cfg!(windows) {
                        Some(format!("file://{}", path.to_str()?))
                    } else {
                        Some(url::Url::from_file_path(path).ok()?.into())
                    }
                });
                let _ = controls.set_metadata(MediaMetadata {
                    title: Some(&now.title),
                    artist: Some(&now.artist),
                    album: Some(&now.album),
                    cover_url: url.as_deref(),
                    duration: now.seconds.map(time),
                });
            }
            Update::State(playing, position, _) => {
                let progress = Some(MediaPosition(time(position)));
                let _ = controls.set_playback(if playing {
                    MediaPlayback::Playing { progress }
                } else {
                    MediaPlayback::Paused { progress }
                });
            }
            Update::Volume(_) => {}
        }
    }
}
