//! Settings and the last queue between launches. Only the first running instance writes them.
use ferrodeck_playlists::{Track as Entry, replace_file};
use ferrodeck_providers::{Gain, LocalTrack, Marks, Mix, Station, Tune};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub service: String,
    pub scope: String,
}

/// Play every track, or every album, at the same loudness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Loudness {
    #[default]
    Off,
    Track,
    Album,
}

impl Loudness {
    pub fn level(self, gain: &Gain) -> f32 {
        let track = gain.track.map(|db| (db, gain.track_peak));
        let album = gain.album.map(|db| (db, gain.album_peak));
        match self {
            Self::Off => None,
            Self::Track => track.or(album),
            Self::Album => album.or(track),
        }
        .map_or(1., |(db, peak)| ferrodeck_audio::loudness(db, peak))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub volume: f32,
    pub shuffled: bool,
    pub repeat: bool,
    pub bypass: bool,
    pub preset: String,
    pub preamp: f32,
    pub bands: [f32; 10],
    /// The name of a headphone and its filters as text.
    pub headphones: String,
    pub correction: String,
    pub crossfeed: bool,
    pub theme: String,
    pub artwork: bool,
    pub motion: bool,
    pub spectrum: bool,
    pub loudness: Loudness,
    pub crossfade: u32,
    /// Of audiobooks.
    pub speed: f64,
    pub waveform: bool,
    /// The most that a stream may use in kbps. Zero keeps the original.
    pub quality: u32,
    /// Go on with similar tracks after the last one.
    pub endless: bool,
    /// Closing the window leaves an icon in the system tray.
    pub tray: bool,
    /// The Deck stays above other windows.
    pub pinned: bool,
    /// Tell the server of a track that it plays.
    pub report: bool,
    /// Leave the queue on the server for other devices.
    pub share: bool,
    /// Show lyrics beside the track, and look for them at lrclib.net too.
    pub lyrics: bool,
    pub online_lyrics: bool,
    /// Empty for the output of the system.
    pub device: String,
    /// Where the music of this device lies.
    pub folders: Vec<PathBuf>,
    /// Open the output at the rate of every track.
    pub exact: bool,
    /// The ID of an application for the status in Discord, or empty.
    pub discord: String,
    pub radio: bool,
    /// Smart playlists.
    pub mixes: Vec<Mix>,
    /// The secrets stay in the system credential store.
    pub accounts: Vec<Account>,
    pub scrobblers: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 0.75,
            shuffled: false,
            repeat: false,
            bypass: false,
            preset: "Flat".into(),
            preamp: 0.,
            bands: [0.; 10],
            headphones: String::new(),
            correction: String::new(),
            crossfeed: false,
            theme: String::new(),
            artwork: true,
            motion: true,
            spectrum: false,
            loudness: Loudness::Off,
            crossfade: 0,
            speed: 1.,
            waveform: false,
            quality: 0,
            endless: false,
            tray: false,
            pinned: false,
            report: true,
            share: false,
            lyrics: false,
            online_lyrics: false,
            device: String::new(),
            folders: Vec::new(),
            exact: false,
            discord: String::new(),
            radio: false,
            mixes: Vec::new(),
            accounts: Vec::new(),
            scrobblers: Vec::new(),
        }
    }
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Queue {
    pub name: String,
    pub tracks: Vec<Entry>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub index: Option<usize>,
    pub seconds: f64,
}

pub struct Store {
    folder: PathBuf,
    lock: Option<File>,
    // The flag marks changes that are not on disk yet.
    settings: Mutex<(Settings, bool)>,
}

pub fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    read_up_to(path, MAX_BYTES)
}

fn read_up_to<T: DeserializeOwned>(path: &Path, most: u64) -> Option<T> {
    let mut data = Vec::new();
    File::open(path)
        .ok()?
        .take(most)
        .read_to_end(&mut data)
        .ok()?;
    serde_json::from_slice(&data).ok()
}

impl Store {
    pub fn open(folder: PathBuf) -> Self {
        let lock = fs::create_dir_all(&folder)
            .and_then(|_| {
                File::options()
                    .create(true)
                    .write(true)
                    .truncate(false)
                    .open(folder.join("state.lock"))
            })
            .ok()
            .filter(|file| file.try_lock().is_ok());
        let mut settings: Settings = read(&folder.join("settings.json")).unwrap_or_default();
        settings.volume = settings.volume.clamp(0., 1.);
        settings.preamp = settings.preamp.clamp(-24., 12.);
        settings.crossfade = settings.crossfade.min(12);
        settings.bands = settings.bands.map(|gain| gain.clamp(-12., 12.));
        Self {
            folder,
            lock,
            settings: Mutex::new((settings, false)),
        }
    }

    pub fn writable(&self) -> bool {
        self.lock.is_some()
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().0.clone()
    }

    pub fn edit(&self, change: impl FnOnce(&mut Settings)) {
        let mut state = self.settings.lock().unwrap();
        let before = state.0.clone();
        change(&mut state.0);
        state.1 |= state.0 != before;
    }

    fn write(&self, name: &str, value: &impl Serialize) -> io::Result<()> {
        if !self.writable() {
            return Ok(());
        }
        replace_file(&self.folder.join(name), &serde_json::to_vec(value)?)
    }

    pub fn unsaved(&self) -> bool {
        self.settings.lock().unwrap().1
    }

    /// A failed write is tried again after the next change.
    pub fn flush(&self) -> io::Result<()> {
        let mut state = self.settings.lock().unwrap();
        if std::mem::take(&mut state.1) {
            self.write("settings.json", &state.0)?;
        }
        Ok(())
    }

    pub fn save_queue(&self, name: &str, tracks: &[Entry]) -> io::Result<()> {
        #[derive(Serialize)]
        struct Saved<'a> {
            name: &'a str,
            tracks: &'a [Entry],
        }
        self.write("queue.json", &Saved { name, tracks })
    }

    pub fn save_position(&self, position: Position) -> io::Result<()> {
        self.write("position.json", &position)
    }

    /// Replaces an earlier picture with the same number.
    pub fn save_art(&self, number: usize, image: &image::RgbaImage) -> Option<PathBuf> {
        if !self.writable() {
            return None;
        }
        let mut data = Vec::new();
        let mut file = io::Cursor::new(&mut data);
        let picture = image::DynamicImage::ImageRgba8(image.clone()).into_rgb8();
        picture.write_to(&mut file, image::ImageFormat::Jpeg).ok()?;
        let path = self.folder.join(format!("cover-{number}.jpg"));
        fs::write(&path, data).ok()?;
        std::path::absolute(path).ok()
    }

    /// The files of the music folders, and what the user did with them.
    pub fn library(&self) -> (Vec<LocalTrack>, Marks) {
        let file = self.folder.join("library.json");
        let tracks = read_up_to(&file, 16 * MAX_BYTES).unwrap_or_default();
        let marks = read_up_to(&self.folder.join("plays.json"), 4 * MAX_BYTES);
        (tracks, marks.unwrap_or_default())
    }

    pub fn save_library(&self, tracks: &[LocalTrack]) -> io::Result<()> {
        self.write("library.json", &tracks)
    }

    /// Plays that ListenBrainz or Last.fm did not get yet.
    pub fn unsent(&self) -> Vec<(String, Tune)> {
        read(&self.folder.join("unsent.json")).unwrap_or_default()
    }

    pub fn save_unsent(&self, plays: &[(String, Tune)]) -> io::Result<()> {
        self.write("unsent.json", &plays)
    }

    pub fn stations(&self) -> Vec<Station> {
        read(&self.folder.join("stations.json")).unwrap_or_default()
    }

    pub fn save_stations(&self, stations: &[Station]) -> io::Result<()> {
        self.write("stations.json", &stations)
    }

    pub fn save_marks(&self, marks: &Marks) -> io::Result<()> {
        self.write("plays.json", marks)
    }

    pub fn queue(&self) -> Option<(Queue, Position)> {
        if !self.writable() {
            return None;
        }
        let queue: Queue = read(&self.folder.join("queue.json"))?;
        let mut position: Position = read(&self.folder.join("position.json")).unwrap_or_default();
        position.index = position.index.filter(|&i| i < queue.tracks.len());
        position.seconds = position.seconds.max(0.);
        (!queue.tracks.is_empty()).then_some((queue, position))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_survives_a_restart_and_a_second_instance_leaves_it_alone() {
        let folder = tempfile::tempdir().unwrap();
        let open = || Store::open(folder.path().join("data"));
        let store = open();
        assert_eq!(store.settings(), Settings::default());
        assert!(store.queue().is_none());
        let tracks = vec![
            Entry {
                path: "/music/a.opus".into(),
                title: "A".into(),
                ..Default::default()
            },
            Entry {
                provider: "Jellyfin-1".into(),
                id: "2".into(),
                title: "B".into(),
                ..Default::default()
            },
        ];
        store.edit(|s| s.volume = 0.3);
        store.flush().unwrap();
        store.save_queue("Mix", &tracks).unwrap();
        let position = Position {
            index: Some(1),
            seconds: 61.5,
        };
        store.save_position(position).unwrap();

        let second = open();
        assert!(!second.writable());
        assert_eq!(second.settings().volume, 0.3);
        assert!(second.queue().is_none());
        second.edit(|s| s.volume = 1.);
        second.flush().unwrap();
        second.save_queue("", &[]).unwrap();
        drop((store, second));

        let store = open();
        assert_eq!(store.settings().volume, 0.3);
        let (queue, saved) = store.queue().unwrap();
        assert_eq!((queue.name.as_str(), queue.tracks), ("Mix", tracks));
        assert_eq!(saved, position);
        store.save_queue("", &[]).unwrap();
        assert!(store.queue().is_none());
    }

    #[test]
    fn loudness_uses_the_other_value_if_one_is_missing() {
        let gain = Gain {
            track: Some(-6.),
            ..Gain::default()
        };
        assert_eq!(Loudness::Off.level(&gain), 1.);
        assert_eq!(Loudness::Album.level(&gain), Loudness::Track.level(&gain));
        assert!((Loudness::Track.level(&gain) - 0.501).abs() < 0.001);
        assert_eq!(Loudness::Track.level(&Gain::default()), 1.);
    }

    #[test]
    fn damaged_or_out_of_range_values_fall_back() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, data: &str| fs::write(folder.path().join(name), data).unwrap();
        write("settings.json", r#"{"volume":9,"preamp":-99,"unknown":1}"#);
        write(
            "queue.json",
            r#"{"name":"","tracks":[{"path":"/a","title":"A"}]}"#,
        );
        write("position.json", r#"{"index":7,"seconds":-3}"#);
        let store = Store::open(folder.path().into());
        let settings = store.settings();
        assert_eq!((settings.volume, settings.preamp), (1., -24.));
        assert_eq!(store.queue().unwrap().1, Position::default());
        write("queue.json", "{");
        assert!(store.queue().is_none());
        drop(store);
        write("settings.json", "");
        let store = Store::open(folder.path().into());
        assert_eq!(store.settings(), Settings::default());
    }
}
