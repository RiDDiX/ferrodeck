//! Independent zone controller. Playback and EQ stay local.
use crate::{PlayerWindow, RemoteAction, RemotePanel, RemoteRow, ZoneView};
use ferrodeck_providers::{Remote, RemoteTrack, Roon, Transport, Zone};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

enum Request {
    Control(String, RemoteAction),
    Search(String, u32),
    Play(String, u64, bool),
}

enum Reply {
    Zones(Vec<Zone>),
    Tracks(String, u32, Vec<RemoteTrack>, bool),
}

struct Controller {
    tx: mpsc::Sender<Request>,
    active: Arc<AtomicBool>,
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Relaxed);
    }
}

enum Target {
    Http(Remote),
    Mpd(ferrodeck_providers::Mpd),
    Roon(Roon),
    #[cfg(feature = "spotify")]
    Spotify(ferrodeck_provider_spotify::Receiver),
}

impl Target {
    fn connect(name: &str, address: &str, key: &str, _active: &AtomicBool) -> Result<Self, String> {
        #[cfg(feature = "spotify")]
        if name == "Spotify" {
            return ferrodeck_provider_spotify::Receiver::login(address, || {
                !_active.load(Ordering::Relaxed)
            })
            .map(Self::Spotify);
        }
        if name == "MPD" {
            ferrodeck_providers::Mpd::connect(address).map(Self::Mpd)
        } else if name == "Roon Server" {
            Roon::connect(address).map(Self::Roon)
        } else {
            Remote::connect(name, address, key).map(Self::Http)
        }
    }

    fn perform(&self, request: Request) -> Result<Reply, String> {
        let (id, action) = match request {
            Request::Control(id, action) => (id, action),
            Request::Search(query, page) => {
                let Self::Http(target) = self else {
                    return Err("No zones available.".into());
                };
                let (rows, more) = target.tracks(&query, page)?;
                return Ok(Reply::Tracks(query, page, rows, more));
            }
            Request::Play(zone, track, append) => {
                let Self::Http(target) = self else {
                    return Err("No zones available.".into());
                };
                target.play_track(&zone, track, append)?;
                (zone, RemoteAction::Refresh)
            }
        };
        let command = match action {
            RemoteAction::Refresh => None,
            RemoteAction::Previous => Some(Transport::Previous),
            RemoteAction::Next => Some(Transport::Next),
            RemoteAction::Play => Some(Transport::Play),
            RemoteAction::Pause => Some(Transport::Pause),
            RemoteAction::VolumeDown => Some(Transport::VolumeDown),
            RemoteAction::VolumeUp => Some(Transport::VolumeUp),
        };
        match self {
            #[cfg(feature = "spotify")]
            Self::Spotify(target) => {
                if let Some(cmd) = command {
                    target.control(cmd)?;
                }
                Ok(Reply::Zones(vec![target.zone()]))
            }
            Self::Http(target) => {
                if let Some(cmd) = command {
                    target.control(&id, cmd)?;
                }
                target.zones().map(Reply::Zones)
            }
            Self::Mpd(target) => {
                if let Some(cmd) = command {
                    target.control(&id, cmd)?;
                }
                target.zones().map(Reply::Zones)
            }
            Self::Roon(target) => {
                if let Some(cmd) = command {
                    target.control(&id, cmd)?;
                }
                target.zones().map(Reply::Zones)
            }
        }
    }
}

pub fn bind(ui: &PlayerWindow) {
    let panel = ui.global::<RemotePanel>();
    panel.on_uses_http(|address| address.trim().to_ascii_lowercase().starts_with("http://"));
    let controller = Rc::new(RefCell::new(None::<Controller>));
    let weak = ui.as_weak();
    panel.on_disconnect({
        let weak = weak.clone();
        let controller = controller.clone();
        move || {
            controller.take();
            if let Some(ui) = weak.upgrade() {
                let panel = ui.global::<RemotePanel>();
                panel.set_name("".into());
                panel.set_zones(Default::default());
                panel.set_rows(Default::default());
                panel.set_query("".into());
                panel.set_page(0);
                panel.set_more(false);
                panel.set_status("".into());
                panel.set_busy(false);
            }
        }
    });
    let submit = {
        let weak = weak.clone();
        let controller = controller.clone();
        move |request| {
            if let Some(ui) = weak.upgrade()
                && let Some(connection) = controller.borrow().as_ref()
            {
                let panel = ui.global::<RemotePanel>();
                if !panel.get_busy() && connection.tx.send(request).is_ok() {
                    panel.set_busy(true);
                    panel.set_status("Updating zone…".into());
                }
            }
        }
    };
    panel.on_send({
        let submit = submit.clone();
        move |id, action| submit(Request::Control(id.into(), action))
    });
    panel.on_search({
        let submit = submit.clone();
        move |query, page| {
            if let Ok(page) = u32::try_from(page) {
                submit(Request::Search(query.trim().into(), page));
            }
        }
    });
    panel.on_play_track(move |zone, id, append| {
        if let Ok(track) = id.parse() {
            submit(Request::Play(zone.into(), track, append));
        }
    });
    panel.on_connect(move |name, address, key| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let panel = ui.global::<RemotePanel>();
        if panel.get_busy() || !panel.get_name().is_empty() {
            return;
        }
        panel.set_name(name.clone());
        panel.set_status("Connecting…".into());
        panel.set_busy(true);
        let (tx, rx) = mpsc::channel::<Request>();
        let active = Arc::new(AtomicBool::new(true));
        *controller.borrow_mut() = Some(Controller {
            tx,
            active: active.clone(),
        });
        let weak = weak.clone();
        thread::spawn(move || {
            let target = Target::connect(&name, &address, &key, &active);
            drop(key);
            let first = std::iter::once(Request::Control(String::new(), RemoteAction::Refresh));
            for (index, request) in first.chain(rx).enumerate() {
                if !active.load(Ordering::Relaxed) {
                    break;
                }
                let result = target
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|t| t.perform(request));
                let failed =
                    target.is_err() || (index == 0 && name == "Music Assistant" && result.is_err());
                let live = active.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if !live.load(Ordering::Relaxed) {
                        return;
                    }
                    let panel = ui.global::<RemotePanel>();
                    panel.set_busy(false);
                    match result {
                        Err(e) => {
                            if failed {
                                panel.set_name("".into());
                            }
                            panel.set_status(e.into());
                        }
                        Ok(Reply::Tracks(query, page, tracks, more)) => {
                            panel.set_status(
                                if tracks.is_empty() { "No results" } else { "" }.into(),
                            );
                            panel.set_query(query.into());
                            panel.set_page(page as i32);
                            panel.set_more(more);
                            let rows = tracks
                                .into_iter()
                                .map(|track| RemoteRow {
                                    id: track.id.to_string().into(),
                                    caption: if track.artist.is_empty() {
                                        track.title
                                    } else {
                                        format!("{}  ·  {}", track.title, track.artist)
                                    }
                                    .into(),
                                })
                                .collect::<Vec<_>>();
                            panel.set_rows(ModelRc::new(VecModel::from(rows)));
                        }
                        Ok(Reply::Zones(zones)) => {
                            panel.set_status(
                                if zones.is_empty() {
                                    "No zones available."
                                } else {
                                    "Snapshot · Playback controls below affect this device."
                                }
                                .into(),
                            );
                            let views = zones
                                .into_iter()
                                .map(|z| ZoneView {
                                    id: z.id.into(),
                                    name: z.name.into(),
                                    playing: z.playing,
                                    volume: z.volume.map_or(-1, |v| v as i32),
                                    track: [z.title, z.artist]
                                        .into_iter()
                                        .filter(|s| !s.is_empty())
                                        .collect::<Vec<_>>()
                                        .join("  ·  ")
                                        .into(),
                                })
                                .collect::<Vec<_>>();
                            panel.set_zones(ModelRc::new(VecModel::from(views)));
                        }
                    }
                });
                if failed {
                    break;
                }
            }
            #[cfg(feature = "spotify")]
            if let Ok(Target::Spotify(receiver)) = target {
                receiver.shutdown();
            }
        });
    });
}
