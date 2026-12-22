//! Copies of tracks from the servers, for times without a connection.
use crate::{LibraryPanel, LocalPanel, PlayerWindow, media, playback::Command, state, tr};
use ferrodeck_playlists::Track as Entry;
use ferrodeck_providers::{Session, Track, Transfer};
use serde::{Deserialize, Serialize};
use slint::ComponentHandle;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc::Sender},
    thread,
    time::{Duration, Instant},
};

const LIST: &str = "downloads.json";
const VARIOUS: &str = "Various Artists";
/// More failures than this in a row mean that the rest will fail as well.
const FAILURES: usize = 3;

/// The source and the ID of a track.
type Key = (String, String);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Copy {
    provider: String,
    id: String,
    /// Below the folder of the downloads, with `/` on every system.
    path: String,
    size: u64,
}

struct Job {
    session: Session,
    track: Track,
    artist: String,
}

#[derive(Default)]
struct State {
    copies: HashMap<Key, Copy>,
    waiting: VecDeque<Job>,
    running: Option<(Key, Transfer)>,
    working: bool,
}

#[derive(Default)]
pub struct Offline {
    /// Empty if another instance owns the downloads.
    folder: PathBuf,
    state: Mutex<State>,
}

/// What became of the downloads since the queue was last empty.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    done: usize,
    failed: usize,
    error: String,
}

/// A name for a file or folder that every system accepts.
fn safe(name: &str) -> String {
    let mut text: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    while text.len() > 100 {
        text.pop();
    }
    let text = text.trim().trim_end_matches('.').trim_end();
    let stem = text.split('.').next().unwrap_or_default().to_uppercase();
    let reserved = matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    match text {
        "" => "Unknown".into(),
        // Hidden folders are easy to miss, and one name is taken.
        _ if reserved || text.starts_with('.') => format!("_{text}"),
        _ => text.into(),
    }
}

fn extension(mime: &str, head: &[u8]) -> Option<&'static str> {
    Some(match head {
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [b'O', b'g', b'g', b'S', ..] if head.windows(8).any(|w| w == b"OpusHead") => "opus",
        [b'O', b'g', b'g', b'S', ..] => "ogg",
        [b'R', b'I', b'F', b'F', ..] => "wav",
        [b'F', b'O', b'R', b'M', ..] => "aiff",
        [b'c', b'a', b'f', b'f', ..] => "caf",
        [0x1a, 0x45, 0xdf, 0xa3, ..] => "mka",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "m4a",
        [b'I', b'D', b'3', ..] => "mp3",
        // The sync word of MPEG audio. Layer 0 is AAC.
        [0xff, second, ..] if second & 0xf6 == 0xf0 => "aac",
        [0xff, second, ..] if second & 0xe0 == 0xe0 => "mp3",
        _ => match mime {
            "audio/mpeg" | "audio/mp3" => "mp3",
            "audio/aac" | "audio/aacp" => "aac",
            _ => return None,
        },
    })
}

impl Offline {
    pub fn open(data: &Path, writable: bool) -> Self {
        if !writable {
            return Self::default();
        }
        let copies: Vec<Copy> = state::read(&data.join(LIST)).unwrap_or_default();
        let copies = copies
            .into_iter()
            .map(|c| ((c.provider.clone(), c.id.clone()), c));
        Self {
            folder: data.join("downloads"),
            state: Mutex::new(State {
                copies: copies.collect(),
                ..State::default()
            }),
        }
    }

    /// The folder with the copies, if there are any.
    pub fn folder(&self) -> Option<PathBuf> {
        let any = !self.state.lock().unwrap().copies.is_empty();
        any.then(|| self.folder.clone())
    }

    pub fn has(&self, track: &Entry) -> bool {
        self.find(track).is_some()
    }

    /// A copy belongs to its track on the server and to its file in the library.
    fn find(&self, track: &Entry) -> Option<Key> {
        let state = self.state.lock().unwrap();
        if track.provider.is_empty() {
            let path = Path::new(&track.path).strip_prefix(&self.folder).ok()?;
            let copy = state
                .copies
                .iter()
                .find(|(_, c)| Path::new(&c.path) == path);
            return copy.map(|(key, _)| key.clone());
        }
        let key = (track.provider.clone(), track.id.clone());
        state.copies.contains_key(&key).then_some(key)
    }

    /// The copy of a server track that can be played now.
    pub fn file(&self, track: &Entry) -> Option<PathBuf> {
        let state = self.state.lock().unwrap();
        let copy = (state.copies).get(&(track.provider.clone(), track.id.clone()))?;
        Some(self.folder.join(&copy.path)).filter(|p| p.is_file())
    }

    /// How many tracks there are, their size, and how many are to come.
    pub fn count(&self) -> (usize, u64, usize) {
        let state = self.state.lock().unwrap();
        let size = state.copies.values().map(|c| c.size).sum();
        let waiting = state.waiting.len() + usize::from(state.running.is_some());
        (state.copies.len(), size, waiting)
    }

    /// Returns how many tracks are new, and whether to start working.
    fn add(&self, session: &Session, tracks: Vec<Track>) -> (usize, bool) {
        let scope = session.cache_scope();
        // An album with several artists stays in one folder.
        let mut artists: HashMap<&str, &str> = HashMap::new();
        for track in &tracks {
            artists
                .entry(&track.album)
                .and_modify(|a| {
                    if *a != track.artist {
                        *a = VARIOUS;
                    }
                })
                .or_insert(&track.artist);
        }
        let artists: Vec<_> = tracks
            .iter()
            .map(|t| match artists[t.album.as_str()] {
                VARIOUS if !t.album.is_empty() => VARIOUS.to_owned(),
                _ => t.artist.clone(),
            })
            .collect();
        let mut state = self.state.lock().unwrap();
        let mut known: HashSet<String> = (state.waiting.iter())
            .filter(|j| j.session.cache_scope() == scope)
            .map(|j| j.track.id.clone())
            .chain(state.running.iter().map(|((_, id), _)| id.clone()))
            .collect();
        let before = state.waiting.len();
        for (track, artist) in tracks.into_iter().zip(artists) {
            let key = (scope.clone(), track.id.clone());
            let there =
                (state.copies.get(&key)).is_some_and(|c| self.folder.join(&c.path).is_file());
            if !there && known.insert(track.id.clone()) {
                state.waiting.push_back(Job {
                    session: session.clone(),
                    track,
                    artist,
                });
            }
        }
        let added = state.waiting.len() - before;
        let start = added > 0 && !state.working;
        state.working |= start;
        (added, start)
    }

    fn save(&self, state: &State) -> io::Result<()> {
        let copies: Vec<_> = state.copies.values().collect();
        let list = self.folder.with_file_name(LIST);
        ferrodeck_playlists::replace_file(&list, &serde_json::to_vec(&copies)?)
    }

    /// Work until nothing waits.
    fn work(&self, news: impl Fn()) -> Outcome {
        let mut outcome = Outcome::default();
        let mut row = 0;
        let mut saved = Instant::now();
        loop {
            let (job, transfer) = {
                let mut state = self.state.lock().unwrap();
                state.running = None;
                let Some(job) = state.waiting.pop_front() else {
                    if let Err(error) = self.save(&state) {
                        outcome.error = error.to_string();
                    }
                    state.working = false;
                    return outcome;
                };
                let transfer = Transfer::default();
                let key = (job.session.cache_scope(), job.track.id.clone());
                state.running = Some((key, transfer.clone()));
                (job, transfer)
            };
            news();
            match self.fetch(&job, &transfer) {
                Ok(copy) => {
                    let mut state = self.state.lock().unwrap();
                    (state.copies).insert((copy.provider.clone(), copy.id.clone()), copy);
                    (outcome.done, row) = (outcome.done + 1, 0);
                    if saved.elapsed() > Duration::from_secs(5) {
                        let _ = self.save(&state);
                        saved = Instant::now();
                    }
                }
                Err(_) if transfer.cancelled() => {}
                Err(error) => {
                    outcome.failed += 1;
                    outcome.error = error;
                    row += 1;
                    if row == FAILURES {
                        let mut state = self.state.lock().unwrap();
                        outcome.failed += state.waiting.len();
                        state.waiting.clear();
                    }
                }
            }
        }
    }

    fn fetch(&self, job: &Job, transfer: &Transfer) -> Result<Copy, String> {
        const BROKEN: &str = "Audio stream interrupted.";
        let text = |error: io::Error| error.to_string();
        let mut stream = job.session.stream(&job.track.id, transfer.clone())?;
        fs::create_dir_all(&self.folder).map_err(text)?;
        let part = self.folder.join(".part");
        let mut file = File::create(&part).map_err(text)?;
        let size = io::copy(&mut stream, &mut file).map_err(text)?;
        let whole = stream.byte_len().is_none_or(|length| length == size);
        if transfer.cancelled() || transfer.failed() || size == 0 || !whole {
            return Err(BROKEN.into());
        }
        // The list must never name a file that a power loss emptied.
        file.sync_data().map_err(text)?;
        let mut head = Vec::new();
        (File::open(&part).and_then(|f| f.take(64).read_to_end(&mut head))).map_err(text)?;
        let extension = extension(stream.mime(), &head).ok_or("No supported media received.")?;
        let path = self.place(job, extension);
        let target = self.folder.join(&path);
        let folder = target.parent().ok_or(BROKEN)?;
        fs::create_dir_all(folder).map_err(text)?;
        fs::rename(&part, &target).map_err(text)?;
        self.fetch_cover(job, folder);
        Ok(Copy {
            provider: job.session.cache_scope(),
            id: job.track.id.clone(),
            path,
            size,
        })
    }

    /// Servers often keep the cover next to the files and not in them.
    fn fetch_cover(&self, job: &Job, folder: &Path) {
        let cover = folder.join("cover.jpg");
        if !job.track.album.is_empty()
            && !cover.exists()
            && let Some(id) = &job.track.cover_id
            && let Ok(data) = job.session.cover(id)
            && let Some(image) = media::jpeg(&data, 512)
        {
            let _ = fs::write(cover, image);
        }
    }

    /// Where a new copy goes. Every copy has a file of its own.
    fn place(&self, job: &Job, extension: &str) -> String {
        let track = &job.track;
        let key = (job.session.cache_scope(), track.id.clone());
        let number = track
            .number
            .map_or_else(String::new, |n| format!("{n:02} "));
        let name = safe(&format!("{number}{}", track.title));
        let base = format!("{}/{}/{name}", safe(&job.artist), safe(&track.album));
        let state = self.state.lock().unwrap();
        let taken = |path: &str| {
            let path = path.to_lowercase();
            (state.copies.iter()).any(|(k, c)| *k != key && c.path.to_lowercase() == path)
        };
        (1..)
            .map(|n| match n {
                1 => format!("{base}.{extension}"),
                n => format!("{base} ({n}).{extension}"),
            })
            .find(|path| !taken(path))
            .unwrap()
    }

    pub fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        state.waiting.clear();
        if let Some((_, transfer)) = &state.running {
            transfer.cancel();
        }
    }

    /// Delete the copies of these tracks, or all of them.
    fn remove(&self, tracks: Option<&[Entry]>) -> Result<usize, String> {
        let keys: Vec<Key> = match tracks {
            Some(tracks) => tracks.iter().filter_map(|t| self.find(t)).collect(),
            None => self.state.lock().unwrap().copies.keys().cloned().collect(),
        };
        let mut state = self.state.lock().unwrap();
        let mut result = Ok(keys.len());
        for key in keys {
            let Some(copy) = state.copies.get(&key) else {
                continue;
            };
            let path = self.folder.join(&copy.path);
            match fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    result = Err(error.to_string());
                    continue;
                }
                _ => state.copies.remove(&key),
            };
            // Folders go with their last track.
            let Some(album) = path.parent() else { continue };
            let left = fs::read_dir(album).into_iter().flatten().flatten();
            if left.into_iter().all(|f| f.file_name() == "cover.jpg") {
                let _ = fs::remove_file(album.join("cover.jpg"));
                let _ = fs::remove_dir(album);
                let _ = album.parent().map(fs::remove_dir);
            }
        }
        self.save(&state).map_err(|e| e.to_string())?;
        result
    }
}

pub fn show(ui: &slint::Weak<PlayerWindow>, offline: &Offline) {
    let (count, size, waiting) = offline.count();
    let _ = ui.upgrade_in_event_loop(move |ui| {
        let panel = ui.global::<LocalPanel>();
        panel.set_downloads(count as i32);
        let size = format!("{} {}", size.div_ceil(1_000_000), tr(&ui, "MB"));
        panel.set_downloads_size(size.into());
        panel.set_waiting(waiting as i32);
        ui.global::<LibraryPanel>().set_has_downloads(count > 0);
    });
}

fn say(ui: &slint::Weak<PlayerWindow>, text: &'static str, count: usize, detail: String) {
    let _ = ui.upgrade_in_event_loop(move |ui| {
        let mut text = tr(&ui, text).replace("%1", &count.to_string());
        if !detail.is_empty() {
            text = format!("{text}  ·  {}", tr(&ui, &detail));
        }
        ui.set_message(text.into());
    });
}

pub fn download(
    offline: Arc<Offline>,
    ui: slint::Weak<PlayerWindow>,
    tx: std::sync::Weak<Sender<Command>>,
    session: &Session,
    tracks: Vec<Track>,
) {
    if offline.folder.as_os_str().is_empty() {
        say(
            &ui,
            "Another FerroDeck window manages the downloads.",
            0,
            String::new(),
        );
        return;
    }
    let (added, start) = offline.add(session, tracks);
    if added == 0 {
        say(&ui, "Already downloaded.", 0, String::new());
    } else {
        say(&ui, "Downloading tracks: %1", added, String::new());
    }
    show(&ui, &offline);
    if !start {
        return;
    }
    thread::spawn(move || {
        let outcome = offline.work(|| show(&ui, &offline));
        show(&ui, &offline);
        if outcome.failed > 0 || !outcome.error.is_empty() {
            say(&ui, "Failed downloads: %1", outcome.failed, outcome.error);
        } else if outcome.done > 0 {
            say(&ui, "Downloaded tracks: %1", outcome.done, String::new());
        }
        if outcome.done > 0
            && let Some(tx) = tx.upgrade()
        {
            let _ = tx.send(Command::Rescan);
        }
    });
}

/// Without tracks everything goes.
pub fn remove(offline: &Offline, ui: &slint::Weak<PlayerWindow>, tracks: Option<&[Entry]>) {
    if tracks.is_none() {
        offline.cancel();
    }
    match offline.remove(tracks) {
        Ok(count) => say(ui, "Removed downloads: %1", count, String::new()),
        Err(error) => {
            let _ = ui.upgrade_in_event_loop(|ui| ui.set_message(error.into()));
        }
    }
    show(ui, offline);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodeck_providers::Local;

    fn job(id: &str, artist: &str, title: &str) -> Job {
        Job {
            session: Session::local(Arc::new(Local::new(|_, _| None))),
            track: Track {
                id: id.into(),
                title: title.into(),
                album: "Album?".into(),
                number: Some(3),
                ..Track::default()
            },
            artist: artist.into(),
        }
    }

    #[test]
    fn names_are_safe_on_every_system() {
        assert_eq!(safe("AC/DC: Live?"), "AC_DC_ Live_");
        assert_eq!(safe("con"), "_con");
        assert_eq!(safe("LPT1.txt"), "_LPT1.txt");
        assert_eq!(safe(" Wait... "), "Wait");
        assert_eq!(safe(".."), "Unknown");
        assert_eq!(safe("..a"), "_..a");
        assert_eq!(safe(&"ä".repeat(90)).len(), 100);
        assert_eq!(extension("text/html", b"<!doctype html>"), None);
        assert_eq!(extension("", b"\0\0\0\x20ftypM4A "), Some("m4a"));
        assert_eq!(extension("audio/ogg", b"OggS....OpusHead"), Some("opus"));
        assert_eq!(extension("audio/mpeg", &[0xff, 0xf1, 0]), Some("aac"));
        assert_eq!(extension("", &[0xff, 0xfb, 0]), Some("mp3"));
    }

    #[test]
    fn copies_survive_a_restart_and_leave_no_empty_folders() {
        let data = tempfile::tempdir().unwrap();
        let offline = Offline::open(data.path(), true);
        assert_eq!(offline.folder(), None);
        let mut paths = Vec::new();
        for id in ["a", "b"] {
            let path = offline.place(&job(id, "Artist", "Same"), "mp3");
            let file = offline.folder.join(&path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, id).unwrap();
            fs::write(file.with_file_name("cover.jpg"), "").unwrap();
            let (provider, id) = ("Plex-1".to_owned(), id.to_owned());
            let key = (provider.clone(), id.clone());
            paths.push(path.clone());
            let copy = Copy {
                provider,
                id,
                path,
                size: 1,
            };
            offline.state.lock().unwrap().copies.insert(key, copy);
        }
        assert_eq!(paths[0], "Artist/Album_/03 Same.mp3");
        assert_eq!(paths[1], "Artist/Album_/03 Same (2).mp3");
        offline.save(&offline.state.lock().unwrap()).unwrap();

        let offline = Offline::open(data.path(), true);
        assert_eq!(offline.count(), (2, 2, 0));
        let server = Entry {
            provider: "Plex-1".into(),
            id: "a".into(),
            ..Entry::default()
        };
        let path = offline.file(&server).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"a");
        // The file in the library is the same download.
        let file = Entry {
            path: path.to_str().unwrap().into(),
            ..Entry::default()
        };
        assert!(offline.has(&file));
        assert_eq!(offline.remove(Some(&[file, server.clone()])), Ok(2));
        assert!(!offline.has(&server) && !path.exists());
        assert!(path.with_file_name("cover.jpg").exists());
        assert_eq!(offline.remove(None), Ok(1));
        assert_eq!(fs::read_dir(&offline.folder).unwrap().count(), 0);
        assert_eq!(Offline::open(data.path(), true).count(), (0, 0, 0));
    }

    #[test]
    fn an_unreachable_server_ends_the_downloads_early() {
        let data = tempfile::tempdir().unwrap();
        let offline = Offline::open(data.path(), true);
        let session = job("", "", "").session;
        let tracks =
            |ids: std::ops::Range<usize>| ids.map(|n| job(&n.to_string(), "", "").track).collect();
        assert_eq!(offline.add(&session, tracks(0..9)), (9, true));
        assert_eq!(offline.add(&session, tracks(5..10)), (1, false));
        let outcome = offline.work(|| ());
        assert_eq!((outcome.done, outcome.failed), (0, 10));
        assert_eq!(offline.count(), (0, 0, 0));
        assert_eq!(offline.add(&session, tracks(0..1)), (1, true));
    }
}
