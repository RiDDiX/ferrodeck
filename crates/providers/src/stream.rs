//! Bounded read-ahead between HTTP and the decoder. The device reads only PCM.
use super::{INVALID, Login, Session, SubsonicAuth};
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
}

type Block = io::Result<Vec<u8>>;

pub struct AudioStream {
    session: Session,
    id: String,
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

    pub fn stream(&self, id: &str, transfer: Transfer) -> Result<AudioStream, String> {
        if transfer.cancelled() {
            return Err("Cancelled.".into());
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
            (id, self.media(id, None, 0)?)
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
            0,
            length,
            Some(response),
        );
        Ok(AudioStream {
            session: self.clone(),
            id: id.into(),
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
                        .media(&id, None, position)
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
