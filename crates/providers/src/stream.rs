//! Bounded read-ahead between HTTP and the decoder. The device reads only PCM.
use super::{INVALID, Login, Session, SubsonicAuth};
use ferrodeck_audio::Prepared;
use ferrodeck_cache::Cache;
use reqwest::{
    blocking::Response,
    header::{CONTENT_RANGE, CONTENT_TYPE, ETAG, LAST_MODIFIED},
};
use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

#[derive(Default)]
struct State {
    cancelled: AtomicBool,
    failed: AtomicBool,
    /// What a radio station plays now.
    title: Mutex<Option<String>>,
}

#[derive(Default, Clone)]
pub struct Transfer(Arc<State>);

impl Transfer {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.0.cancelled.load(Relaxed)
    }
    pub fn failed(&self) -> bool {
        self.0.failed.load(Relaxed)
    }
    pub(super) fn announce(&self, title: String) {
        *self.0.title.lock().unwrap() = Some(title);
    }
    /// A new title since the last call.
    pub fn title(&self) -> Option<String> {
        self.0.title.lock().unwrap().take()
    }
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub(super) type Block = io::Result<Vec<u8>>;

/// A smaller version that the server makes, starting somewhere in the track.
#[derive(Clone, Copy)]
pub(super) struct Reduced {
    pub kbps: u32,
    /// Whole seconds, because Subsonic knows no others.
    pub from: f64,
}

/// A track that can start.
pub struct Ready {
    pub input: Prepared,
    pub mime: String,
    /// Whether other positions work too.
    pub seekable: bool,
    /// The limit that the server had to keep.
    pub kbps: Option<u32>,
}

pub struct AudioStream {
    session: Session,
    id: String,
    less: Option<Reduced>,
    transfer: Transfer,
    length: Option<u64>,
    ranges: bool,
    mime: String,
    position: u64,
    next: u64,
    blocks: Mutex<Receiver<Block>>,
    block: io::Cursor<Vec<u8>>,
    eof: bool,
}

fn scope(provider: &str, server: &str, account: &str) -> String {
    use ring::digest::{Context, SHA256};
    use std::fmt::Write;
    let mut hash = Context::new(&SHA256);
    hash.update(server.as_bytes());
    hash.update(&[0]);
    hash.update(account.as_bytes());
    let mut scope = format!("{provider}-");
    for byte in hash.finish().as_ref() {
        write!(scope, "{byte:02x}").unwrap();
    }
    scope
}

impl Session {
    /// Separate accounts, servers and protocols even when media IDs match.
    pub fn cache_scope(&self) -> String {
        let (provider, account): (&str, &str) = match &*self.login {
            Login::Local(_) => return String::new(),
            Login::Radio(_) => return crate::radio::SCOPE.into(),
            // A verified, owned server can move between local and remote addresses.
            Login::Plex(plex) => return scope("Plex", &plex.machine, ""),
            Login::MediaBrowser { headers, user } => {
                if headers.contains_key("x-emby-token") {
                    ("Emby", user)
                } else {
                    ("Jellyfin", user)
                }
            }
            Login::WebDav { user, .. } => ("WebDAV", user),
            Login::Audiobookshelf(account) => ("Audiobookshelf", &account.user),
            // OpenSubsonic ping omits the account ID for API key authentication.
            Login::Subsonic { service, auth } => match auth {
                SubsonicAuth::Key(key) if *service == "OpenSubsonic" => ("OpenSubsonic-key", key),
                SubsonicAuth::Key(key) => (service, key),
                SubsonicAuth::Account { username, .. } => (service, username),
            },
        };
        scope(provider, self.server.base.as_str(), account)
    }

    pub(super) fn legacy_scope(&self, saved: &str) -> bool {
        matches!(&*self.login, Login::Plex(_))
            && saved.starts_with("Plex-")
            && saved == scope("Plex", self.server.base.as_str(), "")
    }

    /// The length of a track that the server can send with less than its own bitrate.
    fn reducible(&self, id: &str, kbps: u32) -> Option<f64> {
        if kbps == 0
            || !matches!(
                &*self.login,
                Login::Subsonic { .. } | Login::MediaBrowser { .. }
            )
        {
            return None;
        }
        let track = self.details(id).ok()??;
        // A file within the limit comes as it is, and then always from its start.
        let large = track.bitrate_kbps.is_some_and(|own| own > kbps);
        track.length.filter(|_| large).map(f64::from)
    }

    /// Get a track ready from `seconds` on. Zero `kbps` asks for the original file.
    pub fn prepare(
        &self,
        cache: &Cache,
        id: &str,
        seconds: f64,
        kbps: u32,
        transfer: &Transfer,
    ) -> Result<Ready, String> {
        let scope = self.cache_scope();
        let open = |less| {
            let stream = self.open(id, less, transfer.clone())?;
            Ok((
                stream.byte_len(),
                stream.supports_ranges(),
                stream.mime().to_owned(),
                stream,
            ))
        };
        let known = cache.audio(&scope, id).is_some();
        let length = (!known).then(|| self.reducible(id, kbps)).flatten();
        let (input, mime, seekable) = if let Some(length) = length {
            let key = format!("{id}\n{kbps}");
            Prepared::reduced(cache, &scope, &key, seconds, length, |from| {
                open(Some(Reduced { kbps, from }))
            })
        } else {
            Prepared::cached(cache, &scope, id, seconds, || open(None))
        }?;
        Ok(Ready {
            input,
            mime,
            seekable,
            kbps: length.map(|_| kbps),
        })
    }

    pub fn stream(&self, id: &str, transfer: Transfer) -> Result<AudioStream, String> {
        self.open(id, None, transfer)
    }

    fn open(
        &self,
        id: &str,
        less: Option<Reduced>,
        transfer: Transfer,
    ) -> Result<AudioStream, String> {
        if transfer.cancelled() {
            return Err("Cancelled.".into());
        }
        if let Login::Radio(stations) = &*self.login {
            let (mime, blocks) = stations.open(id, transfer.clone())?;
            return Ok(AudioStream {
                session: self.clone(),
                id: id.into(),
                less: None,
                transfer,
                length: None,
                ranges: false,
                mime,
                position: 0,
                next: 0,
                blocks: Mutex::new(blocks),
                block: io::Cursor::default(),
                eof: false,
            });
        }
        let part;
        let (id, response) = if let Login::Plex(account) = &*self.login {
            part = account.part(&self.server, id)?;
            let response = self.media(&part, None, 0);
            if response.is_err() {
                account.forget_part(id);
            }
            (part.as_str(), response?)
        } else {
            (id, self.reduced(id, None, 0, less)?)
        };
        let ranges = response.status() == 206;
        let length = if ranges {
            let total = content_range(&response)
                .and_then(|value| value.rsplit_once('/'))
                .and_then(|(_, n)| n.parse().ok())
                .ok_or(INVALID)?;
            if !valid_range(&response, 0, total) {
                return Err(INVALID.into());
            }
            Some(total)
        } else {
            response.content_length()
        };
        if length == Some(0) {
            return Err(INVALID.into());
        }
        let mime = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let blocks = pump(
            transfer.clone(),
            self.clone(),
            id.into(),
            less,
            0,
            length,
            Some(response),
        );
        Ok(AudioStream {
            session: self.clone(),
            id: id.into(),
            less,
            transfer,
            length,
            ranges,
            mime,
            position: 0,
            next: 0,
            blocks: Mutex::new(blocks),
            block: io::Cursor::default(),
            eof: false,
        })
    }
}

fn content_range(response: &Response) -> Option<&str> {
    response.headers().get(CONTENT_RANGE)?.to_str().ok()
}

fn valid_range(response: &Response, start: u64, length: u64) -> bool {
    start < length
        && content_range(response)
            == Some(format!("bytes {start}-{}/{length}", length - 1).as_str())
        && response
            .content_length()
            .is_none_or(|size| size == length - start)
}

// 32 × 16 KiB. A full channel throttles the download during long pauses.
fn pump(
    transfer: Transfer,
    session: Session,
    id: String,
    less: Option<Reduced>,
    start: u64,
    length: Option<u64>,
    first: Option<Response>,
) -> Receiver<Block> {
    let (tx, rx) = mpsc::sync_channel(32);
    thread::spawn(move || {
        let run = || -> io::Result<()> {
            let mut first = first;
            let mut position = start;
            let mut retries = 0;
            let mut validator = None;
            let invalid = || io::Error::new(io::ErrorKind::InvalidData, INVALID);
            'download: while !transfer.cancelled() {
                let mut response = if let Some(first) = first.take() {
                    first
                } else {
                    session
                        .reduced(&id, None, position, less)
                        .map_err(io::Error::other)?
                };
                let ranges = response.status() == 206;
                let mut skip = 0;
                if ranges {
                    if !valid_range(&response, position, length.ok_or_else(invalid)?) {
                        return Err(invalid());
                    }
                    let current = response
                        .headers()
                        .get(ETAG)
                        .or_else(|| response.headers().get(LAST_MODIFIED));
                    if retries > 0 && current != validator.as_ref() {
                        return Err(invalid());
                    }
                    validator = current.cloned();
                } else if retries != 0
                    || response.status() != 200
                    || response.content_length() != length
                {
                    return Err(invalid());
                } else {
                    // Some servers ignore Range. Discard bytes before the target.
                    skip = position;
                }
                while !transfer.cancelled() {
                    let mut block = vec![0; 16 * 1024];
                    let n = match response.read(&mut block) {
                        Ok(n) if n != 0 => n,
                        _ if ranges && retries < 2 && length.is_some_and(|len| position < len) => {
                            // Resume read-ahead at the last complete block.
                            retries += 1;
                            thread::sleep(Duration::from_millis(100 * retries));
                            continue 'download;
                        }
                        result => return result.map(|_| ()),
                    };
                    let discard = skip.min(n as u64);
                    skip -= discard;
                    if discard == n as u64 {
                        continue;
                    }
                    block.truncate(n);
                    block.drain(..discard as usize);
                    position += block.len() as u64;
                    if tx.send(Ok(block)).is_err() {
                        return Ok(());
                    }
                }
            }
            Ok(())
        };
        let _ = tx.send(
            run()
                .map(|_| Vec::new())
                .map_err(|_| io::Error::other("Audio stream interrupted.")),
        );
    });
    rx
}

impl AudioStream {
    pub fn byte_len(&self) -> Option<u64> {
        self.length
    }
    pub fn supports_ranges(&self) -> bool {
        self.ranges
    }
    pub fn mime(&self) -> &str {
        &self.mime
    }

    fn reposition(&mut self) {
        self.blocks = Mutex::new(pump(
            self.transfer.clone(),
            self.session.clone(),
            self.id.clone(),
            self.less,
            self.position,
            self.length,
            None,
        ));
        self.next = self.position;
        self.block = io::Cursor::default();
        self.eof = false;
    }

    fn read_block(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.length == Some(self.position) {
            return Ok(0);
        }
        if self.position != self.next {
            if self.session.is_live() {
                return Err(io::ErrorKind::Unsupported.into());
            }
            self.reposition();
        }
        while !self.eof {
            if self.transfer.cancelled() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            let n = self.block.read(buf)?;
            if n > 0 {
                self.position += n as u64;
                self.next = self.position;
                return Ok(n);
            }
            match self
                .blocks
                .get_mut()
                .unwrap()
                .recv_timeout(Duration::from_millis(50))
            {
                Ok(block) => {
                    let block = block?;
                    if let Some(len) = self.length {
                        if block.is_empty() && self.position < len {
                            return Err(io::ErrorKind::UnexpectedEof.into());
                        }
                        if block.len() as u64 > len - self.position {
                            return Err(io::ErrorKind::InvalidData.into());
                        }
                    }
                    self.eof = block.is_empty();
                    self.block = io::Cursor::new(block);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
        Ok(0)
    }
}

impl Read for AudioStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_block(buf).inspect_err(|_| {
            if !self.transfer.cancelled() {
                self.transfer.0.failed.store(true, Relaxed);
            }
        })
    }
}

impl Seek for AudioStream {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let pos = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.position.checked_add_signed(n),
            SeekFrom::End(n) => self.length.and_then(|len| len.checked_add_signed(n)),
        }
        .filter(|&p| p == self.position || self.length.is_some_and(|len| p <= len))
        .ok_or(io::ErrorKind::InvalidInput)?;
        self.position = pos;
        Ok(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;

    #[test]
    fn a_smaller_version_starts_where_it_should() {
        const JSON: &str = "application/json";
        const WAV: &str = "RIFF\x44\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\
                           \x01\0\x08\0data\x20\0\0\0@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@";
        let song = |kbps| {
            format!(
                r#"{{"subsonic-response":{{"status":"ok","song":{{"id":"7","title":"A","duration":30,"bitRate":{kbps}}}}}}}"#
            )
        };
        let (large, small) = (song(900), song(96));
        let (base, worker) = mock(vec![
            (JSON, r#"{"subsonic-response":{"status":"ok"}}"#),
            (JSON, &large),
            ("audio/wav", WAV),
            (JSON, &small),
            ("audio/wav", WAV),
        ]);
        let session = crate::navidrome(&base, "sample").unwrap();
        let ready = |seconds| {
            let transfer = Transfer::default();
            session.prepare(&Cache::default(), "7", seconds, 128, &transfer)
        };
        let less = ready(10.4).unwrap();
        assert_eq!((less.kbps, less.seekable), (Some(128), true));
        assert_eq!(less.input.duration(), Some(30.));
        assert_eq!(ready(0.).unwrap().kbps, None);
        let requests = worker.join().unwrap();
        assert!(requests[2].contains("format=opus&maxBitRate=128&timeOffset=10"));
        assert!(requests[4].contains("format=raw"));
    }
}
