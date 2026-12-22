//! Copies of server tracks inside the app, for times without a connection.
use ferrodeck_playlists::{Track as MusicTrack, replace_file};
use ferrodeck_providers::{Session, Track, Transfer};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// More failures than this in a row mean that the rest will fail as well.
const FAILURES: usize = 3;

/// The source and the ID of a track.
type Key = (String, String);

#[derive(Clone, Serialize, Deserialize)]
struct Copy {
    #[serde(flatten)]
    track: MusicTrack,
    number: Option<u32>,
    /// The name of the file. The tracks of an album share the name of their cover.
    file: u64,
    cover: Option<(String, u64)>,
    size: u64,
}

struct Job {
    session: Session,
    track: MusicTrack,
    info: Track,
}

#[derive(Default)]
struct State {
    copies: BTreeMap<Key, Copy>,
    waiting: VecDeque<Job>,
    running: Option<(Key, Transfer)>,
    working: bool,
    error: Option<String>,
}

#[derive(Clone, Default, uniffi::Record)]
pub struct DownloadStatus {
    pub tracks: u32,
    pub size: u64,
    pub waiting: u32,
    /// Why the last download failed.
    pub error: Option<String>,
}

pub struct Downloads {
    folder: PathBuf,
    state: Mutex<State>,
}

fn key(track: &MusicTrack) -> Key {
    (track.provider.clone(), track.id.clone())
}

impl Downloads {
    pub fn open(data: &Path) -> Self {
        let folder = data.join("downloads");
        let copies: Vec<Copy> = fs::read(folder.join("list.json"))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Self {
            folder,
            state: Mutex::new(State {
                copies: copies.into_iter().map(|c| (key(&c.track), c)).collect(),
                ..State::default()
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn path(&self, copy: &Copy) -> PathBuf {
        self.folder.join(copy.file.to_string())
    }

    fn cover_path(&self, name: u64) -> PathBuf {
        self.folder.join(format!("{name}.cover"))
    }

    pub fn file(&self, track: &MusicTrack) -> Option<PathBuf> {
        let path = self.path(self.lock().copies.get(&key(track))?);
        path.is_file().then_some(path)
    }

    pub fn cover(&self, track: &MusicTrack) -> Option<Vec<u8>> {
        let name = self.lock().copies.get(&key(track))?.cover.as_ref()?.1;
        fs::read(self.cover_path(name)).ok()
    }

    pub fn status(&self) -> DownloadStatus {
        let state = self.lock();
        DownloadStatus {
            tracks: state.copies.len() as u32,
            size: state.copies.values().map(|c| c.size).sum(),
            waiting: (state.waiting.len() + usize::from(state.running.is_some())) as u32,
            error: state.error.clone(),
        }
    }

    /// By artist and album, in the order of the album.
    pub fn tracks(&self) -> Vec<MusicTrack> {
        let state = self.lock();
        let mut copies: Vec<_> = state.copies.values().collect();
        copies.sort_by_cached_key(|c| {
            let name = |text: &str| text.to_lowercase();
            let track = &c.track;
            (
                name(&track.album),
                track.album.is_empty().then(|| name(&track.artist)),
                c.number,
                name(&track.title),
            )
        });
        copies.into_iter().map(|c| c.track.clone()).collect()
    }

    pub fn add(self: &Arc<Self>, session: &Session, tracks: Vec<(MusicTrack, Track)>) {
        let mut state = self.lock();
        state.error = None;
        for (track, info) in tracks {
            let key = key(&track);
            let known = state.copies.get(&key).map(|c| self.path(c));
            if known.is_some_and(|path| path.is_file())
                || state
                    .waiting
                    .iter()
                    .any(|j| j.track.id == key.1 && j.track.provider == key.0)
                || state.running.as_ref().is_some_and(|(k, _)| *k == key)
            {
                continue;
            }
            state.waiting.push_back(Job {
                session: session.clone(),
                track,
                info,
            });
        }
        if !state.waiting.is_empty() && !std::mem::replace(&mut state.working, true) {
            let this = self.clone();
            std::thread::spawn(move || this.work());
        }
    }

    fn save(&self, state: &State) -> io::Result<()> {
        let copies: Vec<_> = state.copies.values().collect();
        replace_file(
            &self.folder.join("list.json"),
            &serde_json::to_vec(&copies)?,
        )
    }

    fn work(&self) {
        let mut row = 0;
        loop {
            let (job, transfer) = {
                let mut state = self.lock();
                state.running = None;
                let Some(job) = state.waiting.pop_front() else {
                    state.working = false;
                    return;
                };
                let transfer = Transfer::default();
                state.running = Some((key(&job.track), transfer.clone()));
                (job, transfer)
            };
            let result = self.fetch(&job, &transfer);
            if transfer.cancelled() {
                continue;
            }
            if let Err(error) = result {
                let mut state = self.lock();
                state.error = Some(error);
                row += 1;
                if row == FAILURES {
                    state.waiting.clear();
                }
            } else {
                row = 0;
            }
        }
    }

    fn fetch(&self, job: &Job, transfer: &Transfer) -> Result<(), String> {
        let text = |error: io::Error| error.to_string();
        let mut stream = job.session.stream(&job.track.id, transfer.clone())?;
        fs::create_dir_all(&self.folder).map_err(text)?;
        let part = self.folder.join("part");
        let mut file = File::create(&part).map_err(text)?;
        let size = io::copy(&mut stream, &mut file).map_err(text)?;
        let whole = stream.byte_len().is_none_or(|length| length == size);
        if transfer.cancelled() || transfer.failed() || size == 0 || !whole {
            return Err("Audio stream interrupted.".into());
        }
        // The list must never name a file that a power loss emptied.
        file.sync_data().map_err(text)?;
        let name = {
            let state = self.lock();
            let used = state.copies.values();
            used.map(|c| c.file).max().unwrap_or(0) + 1
        };
        let cover = self.fetch_cover(job, name);
        let copy = Copy {
            track: job.track.clone(),
            number: job.info.number,
            file: name,
            cover,
            size,
        };
        let mut state = self.lock();
        if transfer.cancelled() {
            return Err("Cancelled".into());
        }
        fs::rename(&part, self.path(&copy)).map_err(text)?;
        state.copies.insert(key(&copy.track), copy);
        self.save(&state).map_err(text)
    }

    fn fetch_cover(&self, job: &Job, name: u64) -> Option<(String, u64)> {
        let id = job.info.cover_id.as_ref()?;
        let known = (self.lock().copies.values())
            .filter(|c| c.track.provider == job.track.provider)
            .find_map(|c| c.cover.clone().filter(|(known, _)| known == id));
        if known.is_some() {
            return known;
        }
        let data = job.session.cover(id).ok()?;
        fs::write(self.cover_path(name), data).ok()?;
        Some((id.clone(), name))
    }

    pub fn cancel(&self) {
        let mut state = self.lock();
        state.waiting.clear();
        if let Some((_, transfer)) = &state.running {
            transfer.cancel();
        }
    }

    pub fn remove(&self, tracks: &[MusicTrack]) -> io::Result<()> {
        let mut state = self.lock();
        for track in tracks {
            let key = key(track);
            let Some(copy) = state.copies.get(&key) else {
                continue;
            };
            if let Err(error) = fs::remove_file(self.path(copy))
                && error.kind() != io::ErrorKind::NotFound
            {
                self.save(&state)?;
                return Err(error);
            }
            let cover = state.copies.remove(&key).and_then(|c| c.cover);
            if let Some(cover) = cover
                && !state
                    .copies
                    .values()
                    .any(|c| c.cover.as_ref() == Some(&cover))
            {
                let _ = fs::remove_file(self.cover_path(cover.1));
            }
        }
        if self.folder.exists() {
            self.save(&state)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodeck_providers::Local;

    fn track(id: &str, album: &str) -> MusicTrack {
        MusicTrack {
            provider: "Plex-1".into(),
            id: id.into(),
            title: id.into(),
            album: album.into(),
            ..Default::default()
        }
    }

    #[test]
    fn copies_survive_a_restart_and_share_covers() {
        let data = tempfile::tempdir().unwrap();
        let downloads = Downloads::open(data.path());
        fs::create_dir(&downloads.folder).unwrap();
        for (file, id, number) in [(1, "b", 2), (2, "a", 1)] {
            let copy = Copy {
                track: track(id, "Album"),
                number: Some(number),
                file,
                cover: Some(("c".into(), 1)),
                size: 5,
            };
            fs::write(downloads.path(&copy), id).unwrap();
            let mut state = downloads.lock();
            state.copies.insert(key(&copy.track), copy);
        }
        fs::write(downloads.cover_path(1), "art").unwrap();
        downloads.save(&downloads.lock()).unwrap();

        let downloads = Downloads::open(data.path());
        let [a, b] = [track("a", "Album"), track("b", "Album")];
        assert_eq!(downloads.tracks(), [a.clone(), b.clone()]);
        assert_eq!(downloads.status().size, 10);
        assert_eq!(fs::read(downloads.file(&a).unwrap()).unwrap(), b"a");
        assert!(downloads.file(&track("c", "")).is_none());
        downloads.remove(&[b]).unwrap();
        assert_eq!(downloads.cover(&a).unwrap(), b"art");
        downloads.remove(&[a]).unwrap();
        assert!(!downloads.cover_path(1).exists());
        assert!(Downloads::open(data.path()).tracks().is_empty());
    }

    #[test]
    fn an_unreachable_server_ends_the_downloads_early() {
        let data = tempfile::tempdir().unwrap();
        let downloads = Arc::new(Downloads::open(data.path()));
        let session = Session::local(Arc::new(Local::new(|_, _| None)));
        let jobs = (0..9).map(|n| (track(&n.to_string(), ""), Track::default()));
        downloads.add(&session, jobs.collect());
        while downloads.lock().working {
            std::thread::yield_now();
        }
        let status = downloads.status();
        assert_eq!((status.tracks, status.waiting), (0, 0));
        assert!(status.error.is_some());
    }
}
