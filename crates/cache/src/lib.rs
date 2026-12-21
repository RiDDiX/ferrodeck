//! Shared LRU budget for audio and artwork. Only complete files count as hits.
use ring::digest::{Context, SHA256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

pub const PRESETS_MB: [u64; 7] = [0, 256, 512, 1000, 2000, 5000, 10000];
const MAX_COVER: u64 = 2 * 1024 * 1024;

// Restrict file extensions to known formats regardless of HTTP headers.
// The index names the file, so append new entries.
const FORMATS: &[&str] = &[
    "application/octet-stream",
    "audio/mpeg",
    "audio/ogg",
    "application/ogg",
    "audio/wav",
    "audio/x-wav",
    "audio/wave",
    "audio/mp4",
    "audio/x-m4a",
    "audio/flac",
    "audio/x-flac",
    "audio/aac",
    "audio/opus",
    "audio/aiff",
    "audio/x-aiff",
    "audio/x-caf",
    "audio/matroska",
    "audio/x-matroska",
];

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub audio: u64,
    pub covers: u64,
    pub limit: u64,
    pub automatic: bool,
}

impl Usage {
    fn counter(&mut self, cover: bool) -> &mut u64 {
        if cover {
            &mut self.covers
        } else {
            &mut self.audio
        }
    }
}

type Key = [u8; 32];

fn key(scope: &str, id: &str, size: Option<u32>) -> Key {
    let mut hash = Context::new(&SHA256);
    // Keep existing audio and full-cover keys valid.
    match size {
        None => hash.update(&[0]),
        Some(512) => hash.update(&[1]),
        Some(size) => {
            hash.update(&[2]);
            hash.update(&size.to_be_bytes());
        }
    }
    hash.update(&(scope.len() as u64).to_be_bytes());
    hash.update(scope.as_bytes());
    hash.update(id.as_bytes());
    hash.finish().as_ref().try_into().unwrap()
}

struct Entry {
    path: PathBuf,
    size: u64,
    last: SystemTime,
    mime: Option<&'static str>,
    pending: Option<u64>,
}

#[derive(Default)]
struct Index {
    dir: PathBuf,
    lock: Option<File>,
    entries: HashMap<Key, Entry>,
    usage: Usage,
    ticket: u64,
}

impl Index {
    fn remove(&mut self, key: &Key) -> io::Result<()> {
        if let Some(entry) = self.entries.get(key) {
            if let Err(e) = fs::remove_file(&entry.path)
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e);
            }
            *self.usage.counter(entry.mime.is_none()) -= entry.size;
            self.entries.remove(key);
        }
        Ok(())
    }

    fn reserve(&mut self, bytes: u64) -> io::Result<()> {
        if bytes > self.usage.limit {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let available = self.usage.limit - bytes;
        if self.usage.audio + self.usage.covers <= available {
            return Ok(());
        }
        let mut victims: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.pending.is_none())
            .map(|(key, entry)| (entry.last, *key))
            .collect();
        victims.sort_unstable_by_key(|&(last, _)| std::cmp::Reverse(last));
        while self.usage.audio + self.usage.covers > available {
            let (_, key) = victims.pop().ok_or(io::ErrorKind::StorageFull)?;
            self.remove(&key)?;
        }
        Ok(())
    }

    fn invalidate(&mut self, all: bool) -> io::Result<()> {
        let keys: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, entry)| all || entry.pending.is_some())
            .map(|(key, _)| *key)
            .collect();
        for key in keys {
            self.remove(&key)?;
        }
        Ok(())
    }

    fn scan(&mut self) -> io::Result<()> {
        for item in fs::read_dir(&self.dir)? {
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            let name = item.file_name();
            let Some(name) = name.to_str().and_then(|s| s.strip_prefix("fd-")) else {
                continue;
            };
            let Some((hash, suffix)) = name.split_once('.') else {
                continue;
            };
            let mut key = [0; 32];
            if hex::decode_to_slice(hash, &mut key).is_err() {
                continue;
            }
            let Some((size, kind)) = suffix.split_once('.') else {
                continue;
            };
            if kind == "part" {
                fs::remove_file(item.path())?;
                continue;
            }
            let mime = if kind == "cover" {
                None
            } else {
                let Some(&mime) = kind.parse::<usize>().ok().and_then(|i| FORMATS.get(i)) else {
                    continue;
                };
                Some(mime)
            };
            let metadata = item.metadata()?;
            if metadata.len() == 0
                || size.parse::<u64>() != Ok(metadata.len())
                || (mime.is_none() && metadata.len() > MAX_COVER)
                || self.entries.contains_key(&key)
            {
                fs::remove_file(item.path())?;
                continue;
            }
            *self.usage.counter(mime.is_none()) += metadata.len();
            self.entries.insert(
                key,
                Entry {
                    size: metadata.len(),
                    last: metadata.modified()?,
                    path: item.path(),
                    mime,
                    pending: None,
                },
            );
        }
        self.reserve(0)
    }
}

/// Open once per cache directory and share clones across workers.
#[derive(Clone, Default)]
pub struct Cache(Arc<Mutex<Index>>);

impl Cache {
    pub fn open(dir: impl AsRef<Path>) -> io::Result<Self> {
        let dir = dir.as_ref();
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(dir)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("fd.lock"))?;
        lock.try_lock()?;
        let mut index = Index {
            dir: dir.to_owned(),
            lock: Some(lock),
            ..Index::default()
        };
        match fs::read_to_string(dir.join("fd.settings")) {
            Ok(text) => {
                let invalid =
                    || io::Error::new(io::ErrorKind::InvalidData, "Invalid cache settings.");
                let (limit, automatic) = text.split_once(' ').ok_or_else(invalid)?;
                index.usage.limit = limit.parse().map_err(|_| invalid())?;
                index.usage.automatic = automatic.parse().map_err(|_| invalid())?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => index.usage.automatic = true,
            Err(e) => return Err(e),
        }
        index.scan()?;
        Ok(Self(Arc::new(Mutex::new(index))))
    }

    pub fn usage(&self) -> Usage {
        self.0.lock().unwrap().usage
    }

    /// Zero disables the cache and removes all cached data.
    pub fn configure(&self, max_bytes: u64, automatic: bool) -> io::Result<()> {
        let mut index = self.0.lock().unwrap();
        if index.lock.is_none() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let tmp = index.dir.join("fd.settings.new");
        if let Err(e) = fs::remove_file(&tmp)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
        {
            let mut file = File::create_new(&tmp)?;
            write!(file, "{max_bytes} {automatic}")?;
            file.sync_all()?;
        }
        fs::rename(tmp, index.dir.join("fd.settings"))?;
        index.usage.limit = max_bytes;
        index.usage.automatic = automatic;
        index.invalidate(max_bytes == 0)?;
        index.reserve(0)
    }

    pub fn clear(&self) -> io::Result<()> {
        self.0.lock().unwrap().invalidate(true)
    }

    fn hit(&self, key: Key) -> Option<(File, u64, Option<&'static str>)> {
        let mut index = self.0.lock().unwrap();
        if index.usage.limit == 0 {
            return None;
        }
        let entry = index.entries.get_mut(&key)?;
        if entry.pending.is_some() {
            return None;
        }
        let file = File::options().read(true).write(true).open(&entry.path);
        let Some(file) = file
            .ok()
            .filter(|f| f.metadata().is_ok_and(|m| m.len() == entry.size))
        else {
            let _ = index.remove(&key);
            return None;
        };
        entry.last = SystemTime::now();
        let _ = file.set_modified(entry.last);
        Some((file, entry.size, entry.mime))
    }

    pub fn audio(&self, scope: &str, id: &str) -> Option<(File, u64, &'static str)> {
        let (file, len, mime) = self.hit(key(scope, id, None))?;
        Some((file, len, mime?))
    }

    pub fn remove_audio(&self, scope: &str, id: &str) -> io::Result<()> {
        let mut index = self.0.lock().unwrap();
        let key = key(scope, id, None);
        if index.entries.get(&key).is_some_and(|e| e.pending.is_none()) {
            index.remove(&key)?;
        }
        Ok(())
    }

    pub fn cover(
        &self,
        scope: &str,
        id: &str,
        fetch: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<Vec<u8>, String> {
        self.thumbnail(scope, id, 512, fetch)
    }

    pub fn thumbnail(
        &self,
        scope: &str,
        id: &str,
        size: u32,
        fetch: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<Vec<u8>, String> {
        let key = key(scope, id, Some(size));
        if let Some((file, len, _)) = self.hit(key) {
            let mut bytes = Vec::with_capacity(len as usize);
            if file.take(MAX_COVER + 1).read_to_end(&mut bytes).is_ok() && bytes.len() as u64 == len
            {
                return Ok(bytes);
            }
            let mut index = self.0.lock().unwrap();
            if index.entries.get(&key).is_some_and(|e| e.pending.is_none()) {
                let _ = index.remove(&key);
            }
        }
        let writer = self.begin(key, None, None);
        let bytes = fetch()?;
        if let Some(mut writer) = writer
            && bytes.len() as u64 <= MAX_COVER
        {
            let _ = writer.record(0, &bytes, Some(bytes.len() as u64));
        }
        Ok(bytes)
    }

    pub fn record<R>(
        &self,
        scope: &str,
        id: &str,
        length: Option<u64>,
        mime: &str,
        source: R,
    ) -> Recording<R> {
        let format = FORMATS.iter().position(|&s| s == mime).unwrap_or_default();
        let writer = self.begin(key(scope, id, None), length, Some(format));
        Recording {
            source,
            writer,
            position: 0,
            length,
        }
    }

    fn begin(&self, key: Key, length: Option<u64>, format: Option<usize>) -> Option<Writer> {
        let mut index = self.0.lock().unwrap();
        if index.usage.limit == 0
            || length.is_some_and(|len| len == 0 || len > index.usage.limit)
            || (format.is_some() && !index.usage.automatic)
            || index.entries.contains_key(&key)
        {
            return None;
        }
        index.ticket += 1;
        let ticket = index.ticket;
        let path = index
            .dir
            .join(format!("fd-{}.{ticket}.part", hex::encode(key)));
        let file = File::create_new(&path).ok()?;
        index.entries.insert(
            key,
            Entry {
                size: 0,
                last: SystemTime::now(),
                path,
                mime: format.map(|i| FORMATS[i]),
                pending: Some(ticket),
            },
        );
        Some(Writer {
            cache: self.clone(),
            key,
            file,
            format,
            ticket,
            ranges: vec![],
        })
    }
}

struct Writer {
    cache: Cache,
    key: Key,
    file: File,
    format: Option<usize>,
    ticket: u64,
    ranges: Vec<Range<u64>>,
}

impl Writer {
    fn active(&self, index: &Index) -> bool {
        index.entries.get(&self.key).and_then(|e| e.pending) == Some(self.ticket)
    }

    // During startup the decoder may seek to the end and back.
    fn record(&mut self, start: u64, bytes: &[u8], length: Option<u64>) -> io::Result<bool> {
        let mut index = self.cache.0.lock().unwrap();
        if !self.active(&index) {
            return Ok(false);
        }
        let end = start
            .checked_add(bytes.len() as u64)
            .ok_or(io::ErrorKind::InvalidData)?;
        if end > index.usage.limit || length.is_some_and(|len| end > len) {
            return Ok(false);
        }
        let mut added = bytes.len() as u64;
        if !bytes.is_empty() {
            let first = self.ranges.partition_point(|r| r.end < start);
            let last = self.ranges.partition_point(|r| r.start <= end);
            let mut merged = start..end;
            for r in &self.ranges[first..last] {
                added -= end.min(r.end) - start.max(r.start);
                merged.start = merged.start.min(r.start);
                merged.end = merged.end.max(r.end);
            }
            if added != 0 {
                index.reserve(added)?;
                self.file.seek(SeekFrom::Start(start))?;
                self.file.write_all(bytes)?;
                self.ranges.splice(first..last, [merged]);
                index.entries.get_mut(&self.key).unwrap().size += added;
                *index.usage.counter(self.format.is_none()) += added;
            }
        }
        let Some(length) = length else {
            return Ok(true);
        };
        if length == 0 || !matches!(&self.ranges[..], [r] if r.start == 0 && r.end == length) {
            return Ok(true);
        }
        let entry = index.entries.get_mut(&self.key).unwrap();
        let format = self
            .format
            .map_or_else(|| "cover".into(), |i| i.to_string());
        let target = entry
            .path
            .with_file_name(format!("fd-{}.{length}.{format}", hex::encode(self.key)));
        fs::rename(&entry.path, &target)?;
        entry.path = target;
        entry.pending = None;
        entry.last = SystemTime::now();
        Ok(false)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let mut index = self.cache.0.lock().unwrap();
        if self.active(&index) {
            let _ = index.remove(&self.key);
        }
    }
}

pub struct Recording<R> {
    source: R,
    writer: Option<Writer>,
    position: u64,
    length: Option<u64>,
}

impl<R: Read> Read for Recording<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let size = self.source.read(buf)?;
        if let Some(writer) = &mut self.writer
            && !buf.is_empty()
        {
            let length = self.length.or_else(|| (size == 0).then_some(self.position));
            if !writer
                .record(self.position, &buf[..size], length)
                .unwrap_or(false)
            {
                self.writer = None;
            }
        }
        self.position += size as u64;
        Ok(size)
    }
}

impl<R: Seek> Seek for Recording<R> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.position = self.source.seek(from)?;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests;
