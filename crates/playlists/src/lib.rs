//! Local playlists with portable references to files and server tracks.
mod m3u8;

use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use url::Url;

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_TRACKS: usize = 10_000;

#[derive(Clone, Copy, Debug)]
pub enum Format {
    Json,
    M3u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    pub name: String,
    #[serde(deserialize_with = "read_tracks")]
    pub tracks: Vec<Track>,
}

impl Playlist {
    pub fn includes(&self, track: &Track) -> bool {
        self.tracks.iter().any(|t| t.source() == track.source())
    }
}

// Even small JSON objects occupy a full Track after parsing.
fn read_tracks<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<Track>, D::Error> {
    use serde::de::{Error, SeqAccess, Visitor};
    struct Tracks;
    impl<'de> Visitor<'de> for Tracks {
        type Value = Vec<Track>;

        fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
            out.write_str("list of tracks")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Track>, A::Error> {
            let mut tracks = Vec::new();
            while let Some(track) = seq.next_element()? {
                if tracks.len() == MAX_TRACKS {
                    return Err(A::Error::custom("Too many playlist entries."));
                }
                tracks.push(track);
            }
            Ok(tracks)
        }
    }
    input.deserialize_seq(Tracks)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn check_size(size: usize) -> io::Result<()> {
    if size > MAX_BYTES {
        return Err(invalid("All playlists together must fit within 2 MiB."));
    }
    Ok(())
}

fn line(value: &str) -> bool {
    !value.contains(['\n', '\r', '\0'])
}

impl Track {
    fn validate(&self) -> io::Result<()> {
        let local = self.provider.is_empty() && self.id.is_empty() && !self.path.trim().is_empty();
        let server =
            self.path.is_empty() && !self.provider.trim().is_empty() && !self.id.trim().is_empty();
        if !(local || server)
            || [
                &self.path,
                &self.id,
                &self.provider,
                &self.title,
                &self.artist,
                &self.album,
            ]
            .iter()
            .any(|s| !line(s))
            || [&self.provider, &self.id]
                .iter()
                .any(|s| s.contains("://") || s.contains(['?', '#']))
            || (self.path.contains("://") && !self.path.starts_with("content://"))
            || self.path.starts_with("//")
            || self.path.starts_with(r"\\")
        {
            return Err(invalid("Invalid track or unsafe reference."));
        }
        Ok(())
    }

    fn source(&self) -> (&str, &str, &Path) {
        (&self.provider, &self.id, Path::new(&self.path))
    }

    /// Only missing files can be matched by tags. A server ID belongs to one source.
    pub fn resolve<'a>(&self, catalog: &'a [Track]) -> Option<&'a Track> {
        if catalog.is_empty() {
            return None;
        }
        if let Some(track) = catalog.iter().find(|t| self.source() == t.source()) {
            return Some(track);
        }
        fn matches(a: &str, b: &str) -> bool {
            a.trim().is_empty() || a.trim().to_lowercase() == b.trim().to_lowercase()
        }
        if self.path.is_empty() || self.title.trim().is_empty() || Path::new(&self.path).is_file() {
            return None;
        }
        let mut candidates = catalog.iter().filter(|t| {
            matches(&self.title, &t.title)
                && matches(&self.artist, &t.artist)
                && matches(&self.album, &t.album)
        });
        let first = candidates.next()?;
        candidates
            .all(|t| first.source() == t.source())
            .then_some(first)
    }

    fn rebase(&mut self, base: &Path) -> io::Result<()> {
        if self.path.is_empty() || self.path.starts_with("content://") {
            return Ok(());
        }
        self.path = if self.path.starts_with("file://") {
            Url::parse(&self.path)
                .ok()
                .filter(|url| {
                    url.query().is_none() && url.fragment().is_none() && url.host().is_none()
                })
                .and_then(|url| url.to_file_path().ok())
                .ok_or_else(|| invalid("Invalid local file URL."))?
        } else {
            self.validate()?;
            if self.path.as_bytes().get(1) == Some(&b':') {
                return Ok(());
            }
            base.join(&self.path)
        }
        .into_os_string()
        .into_string()
        .map_err(|_| invalid("File path is not UTF-8."))?;
        Ok(())
    }
}

fn validate(lists: &[Playlist]) -> io::Result<()> {
    let mut count = 0;
    for list in lists {
        if list.name.trim().is_empty() || !line(&list.name) {
            return Err(invalid("Enter a valid playlist name."));
        }
        count += list.tracks.len();
        if count > MAX_TRACKS {
            return Err(invalid("Playlists can contain up to 10,000 entries."));
        }
        for track in &list.tracks {
            track.validate()?;
        }
    }
    Ok(())
}

pub struct Library {
    path: PathBuf,
    lists: Vec<Playlist>,
    _lock: File,
}

fn index_error() -> io::Error {
    invalid("Playlist or track not found.")
}

fn reorder<T>(items: &mut [T], from: usize, to: usize) -> io::Result<()> {
    if from.max(to) >= items.len() {
        return Err(index_error());
    }
    if from < to {
        items[from..=to].rotate_left(1);
    } else {
        items[to..=from].rotate_right(1);
    }
    Ok(())
}

/// Write a complete file next to the old one, then swap them.
pub fn replace_file(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = NamedTempFile::new_in(path.parent().ok_or_else(index_error)?)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

impl Library {
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let parent = path.parent().ok_or_else(index_error)?;
        fs::create_dir_all(parent)?;
        // The lock survives atomic replacement of the JSON file.
        let lock = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(path.with_added_extension("lock"))?;
        lock.try_lock()?;
        let lists = match File::open(&path) {
            Ok(file) => {
                let mut data = Vec::new();
                file.take(MAX_BYTES as u64 + 1).read_to_end(&mut data)?;
                check_size(data.len())?;
                serde_json::from_slice(&data)?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        validate(&lists)?;
        Ok(Self {
            path,
            lists,
            _lock: lock,
        })
    }

    pub fn lists(&self) -> &[Playlist] {
        &self.lists
    }

    pub fn membership(&self, tracks: &[Track]) -> Vec<bool> {
        let saved: HashSet<_> = self
            .lists
            .iter()
            .flat_map(|l| &l.tracks)
            .map(Track::source)
            .collect();
        tracks.iter().map(|t| saved.contains(&t.source())).collect()
    }

    fn edit<T>(
        &mut self,
        change: impl FnOnce(&mut Vec<Playlist>) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut lists = self.lists.clone();
        let result = change(&mut lists)?;
        validate(&lists)?;
        let data = serde_json::to_vec(&lists)?;
        check_size(data.len())?;
        replace_file(&self.path, &data)?;
        self.lists = lists;
        Ok(result)
    }

    fn insert(&mut self, playlist: Playlist) -> io::Result<usize> {
        self.edit(|lists| {
            lists.push(playlist);
            Ok(lists.len() - 1)
        })
    }

    pub fn create(&mut self, name: &str) -> io::Result<usize> {
        self.insert(Playlist {
            name: name.trim().into(),
            tracks: Vec::new(),
        })
    }

    pub fn create_with_track(&mut self, name: &str, track: Track) -> io::Result<usize> {
        self.insert(Playlist {
            name: name.trim().into(),
            tracks: vec![track],
        })
    }

    pub fn rename(&mut self, index: usize, name: &str) -> io::Result<()> {
        self.edit(|lists| {
            lists.get_mut(index).ok_or_else(index_error)?.name = name.trim().into();
            Ok(())
        })
    }

    pub fn delete(&mut self, index: usize) -> io::Result<()> {
        self.edit(|lists| {
            lists.get(index).ok_or_else(index_error)?;
            lists.remove(index);
            Ok(())
        })
    }

    pub fn move_list(&mut self, from: usize, to: usize) -> io::Result<()> {
        self.edit(|lists| reorder(lists, from, to))
    }

    pub fn add(&mut self, index: usize, track: Track) -> io::Result<()> {
        self.edit(|lists| {
            lists
                .get_mut(index)
                .ok_or_else(index_error)?
                .tracks
                .push(track);
            Ok(())
        })
    }

    pub fn undo_add(&mut self, index: usize, track: &Track, created: bool) -> io::Result<()> {
        let list = self.lists.get(index).ok_or_else(index_error)?;
        if list.tracks.last() != Some(track) || (created && list.tracks.len() != 1) {
            return Err(index_error());
        }
        if created {
            self.delete(index)
        } else {
            self.remove(index, list.tracks.len() - 1)
        }
    }

    pub fn remove(&mut self, index: usize, pos: usize) -> io::Result<()> {
        self.edit(|lists| {
            let tracks = &mut lists.get_mut(index).ok_or_else(index_error)?.tracks;
            tracks.get(pos).ok_or_else(index_error)?;
            tracks.remove(pos);
            Ok(())
        })
    }

    pub fn move_track(&mut self, index: usize, from: usize, to: usize) -> io::Result<()> {
        self.edit(|lists| {
            reorder(
                &mut lists.get_mut(index).ok_or_else(index_error)?.tracks,
                from,
                to,
            )
        })
    }

    pub fn import(
        &mut self,
        format: Format,
        data: &str,
        name: &str,
        base: &Path,
        catalog: &[Track],
    ) -> io::Result<usize> {
        check_size(data.len())?;
        let data = data.trim_start_matches('\u{feff}');
        let mut playlist: Playlist = match format {
            Format::Json => serde_json::from_str(data)?,
            Format::M3u8 => m3u8::read(data, name)?,
        };
        for track in &mut playlist.tracks {
            track.rebase(base)?;
            track.validate()?;
            if let Some(found) = track.resolve(catalog) {
                track.path.clone_from(&found.path);
                track.provider.clone_from(&found.provider);
                track.id.clone_from(&found.id);
                if track.title.is_empty() {
                    track.title.clone_from(&found.title);
                }
                if track.artist.is_empty() {
                    track.artist.clone_from(&found.artist);
                }
                if track.album.is_empty() {
                    track.album.clone_from(&found.album);
                }
                track.duration = track.duration.or(found.duration);
            }
        }
        self.insert(playlist)
    }

    pub fn export_file(&self, index: usize, format: Format, path: &Path) -> io::Result<()> {
        if path.exists() && path.canonicalize()? == self.path.canonicalize()? {
            return Err(invalid("Select a different destination file."));
        }
        let data = self.export(index, format)?;
        replace_file(path, data.as_bytes())
    }

    pub fn export(&self, index: usize, format: Format) -> io::Result<String> {
        let playlist = self.lists.get(index).ok_or_else(index_error)?;
        let data = match format {
            Format::Json => serde_json::to_string(playlist)?,
            Format::M3u8 => m3u8::write(playlist),
        };
        check_size(data.len())?;
        Ok(data)
    }
}
