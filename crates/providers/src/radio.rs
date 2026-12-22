//! Internet radio: stations of the user, and a search in a public directory.
use super::*;
use crate::stream::{Block, Transfer};
use reqwest::header::{CONTENT_TYPE, HeaderName, USER_AGENT};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{self, Read},
    sync::{
        Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
};

pub const SCOPE: &str = "Radio-stations";
const DIRECTORY: &str = "https://all.api.radio-browser.info";
const UNSUPPORTED: &str = "This station uses a format that is not supported.";
const LONGEST_LIST: u64 = 64 * 1024;
/// Attempts to come back after a lost connection.
const RETRIES: u32 = 5;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Station {
    pub url: String,
    pub name: String,
    pub detail: String,
}

/// The stations of the user.
pub struct Radio {
    client: Client,
    directory: Server,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    saved: Vec<Station>,
    changed: bool,
    /// From the last searches, for names of newly saved stations.
    seen: HashMap<String, Station>,
}

impl Radio {
    pub fn new(saved: Vec<Station>) -> Result<Self, String> {
        Self::with(saved, DIRECTORY)
    }

    fn with(saved: Vec<Station>, directory: &str) -> Result<Self, String> {
        let client = Client::builder()
            .redirect(Policy::limited(5))
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            // For every read, not for the whole program.
            .timeout(Duration::from_secs(15))
            .build();
        Ok(Self {
            client: client.map_err(|_| "Could not start HTTP client.")?,
            directory: Server::new(directory)?,
            state: Mutex::new(State {
                saved,
                ..State::default()
            }),
        })
    }

    /// The saved stations, if they changed since the last call.
    pub fn changed(&self) -> Option<Vec<Station>> {
        let mut state = self.state.lock().unwrap();
        std::mem::take(&mut state.changed).then(|| state.saved.clone())
    }

    pub(super) fn set_favorite(&self, url: &str, favorite: bool) {
        let mut state = self.state.lock().unwrap();
        let known = state.saved.iter().position(|s| s.url == url);
        match known {
            Some(index) if !favorite => {
                let station = state.saved.remove(index);
                state.seen.insert(station.url.clone(), station);
            }
            None if favorite => {
                let station = state.seen.get(url).cloned();
                let station = station.unwrap_or_else(|| Station {
                    url: url.into(),
                    name: host(url),
                    detail: String::new(),
                });
                state.saved.push(station);
                (state.saved).sort_by_cached_key(|s| (s.name.to_lowercase(), s.url.clone()));
            }
            _ => return,
        }
        state.changed = true;
    }

    /// Without a query these are the stations of the user. An address is a station too.
    pub(super) fn browse(
        &self,
        query: &str,
        cursor: &mut Cursor,
    ) -> Result<(Vec<Track>, bool), String> {
        if query.is_empty() {
            let state = self.state.lock().unwrap();
            return Ok((state.saved.iter().map(|s| track(s, true)).collect(), false));
        }
        let (found, more) = if address(query) {
            let station = Station {
                url: query.into(),
                name: host(query),
                detail: String::new(),
            };
            (vec![station], false)
        } else {
            let found = self.find(query, cursor.offset)?;
            cursor.offset += LIMIT;
            let more = found.len() == LIMIT;
            (found, more)
        };
        let mut state = self.state.lock().unwrap();
        if state.seen.len() > 5000 {
            state.seen.clear();
        }
        let mut tracks: Vec<Track> = Vec::new();
        for station in found {
            if !address(&station.url) || tracks.iter().any(|t| t.id == station.url) {
                continue;
            }
            let saved = state.saved.iter().any(|s| s.url == station.url);
            tracks.push(track(&station, saved));
            state.seen.insert(station.url.clone(), station);
        }
        Ok((tracks, more))
    }

    fn find(&self, name: &str, offset: usize) -> Result<Vec<Station>, String> {
        let request = self
            .directory
            .client
            .get(self.directory.url("json/stations/search"));
        let request = request.header(USER_AGENT, "FerroDeck").query(&[
            ("name", name),
            ("limit", &LIMIT.to_string()),
            ("offset", &offset.to_string()),
            ("hidebroken", "true"),
            ("order", "clickcount"),
            ("reverse", "true"),
        ]);
        let data = json(request)?;
        let rows = data.as_array().ok_or(INVALID)?;
        Ok(rows
            .iter()
            .map(|row| {
                let text = |key: &str| row[key].as_str().unwrap_or_default().trim().to_owned();
                let url = Some(text("url_resolved")).filter(|url| !url.is_empty());
                let rate = row["bitrate"].as_u64().filter(|&n| n > 0);
                let format = match rate {
                    Some(rate) => format!("{} {rate} kbps", text("codec")),
                    None => text("codec"),
                };
                let detail = [text("country"), format];
                Station {
                    url: url.unwrap_or_else(|| text("url")),
                    name: text("name"),
                    detail: detail
                        .into_iter()
                        .filter(|s| !s.is_empty() && s != "UNKNOWN")
                        .collect::<Vec<_>>()
                        .join(" · "),
                }
            })
            .collect())
    }

    /// Ask for the program with its titles. Playlists lead to the address in them.
    fn request(&self, url: &str) -> Result<Response, String> {
        let mut url = url.to_owned();
        for _ in 0..3 {
            let request = self.client.get(&url).header(USER_AGENT, "FerroDeck");
            let response = send(request.header("icy-metadata", "1"))?;
            let kind = mime(&response);
            let path = response.url().path().to_ascii_lowercase();
            let list = ["mpegurl", "scpls", "pls+xml"]
                .iter()
                .any(|k| kind.contains(k))
                || (!kind.starts_with("audio/")
                    && [".m3u", ".m3u8", ".pls"]
                        .iter()
                        .any(|end| path.ends_with(end)));
            if !list {
                return Ok(response);
            }
            let text = limited(response, LONGEST_LIST)?;
            url = first_address(&String::from_utf8_lossy(&text))?;
        }
        Err(INVALID.into())
    }

    /// Start to receive a station. Blocks end with an error, because a program never ends.
    pub(super) fn open(
        self: &Arc<Self>,
        url: &str,
        transfer: Transfer,
    ) -> Result<(String, Receiver<Block>), String> {
        let response = self.request(url)?;
        let kind = mime(&response);
        if kind.starts_with("text/") {
            return Err(UNSUPPORTED.into());
        }
        // About half a minute at a usual bit rate.
        let (tx, rx) = mpsc::sync_channel(64);
        let (radio, url, ogg) = (self.clone(), url.to_owned(), kind.contains("ogg"));
        let format = kind.clone();
        thread::spawn(move || {
            let mut next = Some(response);
            let mut attempt = 0;
            while !transfer.cancelled() && attempt <= RETRIES {
                if let Some(response) = next.take() {
                    match pump(response, &transfer, &tx) {
                        // Nobody listens any more.
                        None => return,
                        Some(true) => attempt = 0,
                        Some(false) => {}
                    }
                    // An Ogg stream cannot start again in the middle.
                    if ogg {
                        break;
                    }
                }
                attempt += 1;
                for _ in 0..attempt * 10 {
                    if transfer.cancelled() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                next = radio.request(&url).ok().filter(|r| mime(r) == kind);
            }
            let _ = tx.send(Err(io::ErrorKind::ConnectionAborted.into()));
        });
        Ok((format, rx))
    }
}

/// Pass on the sound and take the titles out of it. Returns whether anything came.
fn pump(mut response: Response, transfer: &Transfer, tx: &SyncSender<Block>) -> Option<bool> {
    const BLOCK: usize = 8 * 1024;
    let interval = HeaderName::from_static("icy-metaint");
    let interval: Option<usize> = (response.headers().get(interval))
        .and_then(|v| v.to_str().ok()?.trim().parse().ok())
        .filter(|&n| n > 0);
    let mut left = interval;
    let mut received = false;
    loop {
        if transfer.cancelled() {
            return None;
        }
        if left == Some(0) {
            let mut length = [0];
            let mut text = Vec::new();
            let read = response.read_exact(&mut length).and_then(|_| {
                text.resize(usize::from(length[0]) * 16, 0);
                response.read_exact(&mut text)
            });
            if read.is_err() {
                return Some(received);
            }
            if let Some(title) = title(&text) {
                transfer.announce(title);
            }
            left = interval;
            continue;
        }
        let mut block = vec![0; left.unwrap_or(BLOCK).min(BLOCK)];
        match response.read(&mut block) {
            Ok(n) if n > 0 => {
                block.truncate(n);
                left = left.map(|left| left - n);
                received = true;
                tx.send(Ok(block)).ok()?;
            }
            _ => return Some(received),
        }
    }
}

fn title(data: &[u8]) -> Option<String> {
    let end = data.iter().rposition(|&b| b != 0)? + 1;
    let data = &data[..end];
    // Old stations write Latin-1.
    let text = String::from_utf8(data.into())
        .unwrap_or_else(|_| data.iter().map(|&b| char::from(b)).collect());
    let (_, text) = text.split_once("StreamTitle='")?;
    let end = text.find("';").or_else(|| text.rfind('\''))?;
    Some(text[..end].trim().to_owned())
}

fn mime(response: &Response) -> String {
    let kind = response.headers().get(CONTENT_TYPE);
    let kind = kind.and_then(|v| v.to_str().ok()).unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default();
    kind.trim().to_ascii_lowercase()
}

fn first_address(list: &str) -> Result<String, String> {
    if list.contains("#EXT-X-") {
        return Err(UNSUPPORTED.into());
    }
    let mut lines = list.lines().map(str::trim).filter(|l| !l.starts_with('#'));
    lines
        .find_map(|line| {
            let start = line.to_ascii_lowercase().find("http")?;
            let end = line[start..].find(['"', '<', '\'']);
            let url = &line[start..end.map_or(line.len(), |end| start + end)];
            address(url).then(|| url.to_owned())
        })
        .ok_or_else(|| INVALID.into())
}

pub(super) fn address(url: &str) -> bool {
    url.len() <= 2048
        && Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
}

fn host(url: &str) -> String {
    let url = Url::parse(url).ok();
    let host = url.as_ref().and_then(Url::host_str);
    host.unwrap_or_default().trim_start_matches("www.").into()
}

fn track(station: &Station, favorite: bool) -> Track {
    Track {
        id: station.url.clone(),
        title: station.name.clone(),
        artist: station.detail.clone(),
        favorite,
        ..Track::default()
    }
}

impl Session {
    pub fn radio(stations: Arc<Radio>) -> Self {
        Self {
            server: Server {
                client: stations.client.clone(),
                base: stations.directory.base.clone(),
            },
            login: Arc::new(Login::Radio(stations)),
        }
    }

    /// Whether tracks are programs without an end.
    pub fn is_live(&self) -> bool {
        matches!(&*self.login, Login::Radio(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;

    #[test]
    fn stations_are_found_kept_and_removed() {
        let (url, server) = mock(vec![(
            "application/json",
            r#"[{"name":" Jazz ","url":"http://a/x.m3u","url_resolved":"http://a/x","codec":"MP3","bitrate":128,"country":"Norway"},
                {"name":"Again","url":"http://a/x","url_resolved":"","codec":"UNKNOWN","bitrate":0,"country":""},
                {"name":"Bad","url":"file:///etc/passwd","url_resolved":null}]"#,
        )]);
        let radio = Arc::new(Radio::with(Vec::new(), &url).unwrap());
        let session = Session::radio(radio.clone());
        let find = |query: &str| session.browse("radio", query, &mut Cursor::default());
        assert!(find("").unwrap().0.is_empty());
        let (found, more) = find("jazz & co").unwrap();
        assert!(!more && found.len() == 1 && !found[0].favorite);
        assert_eq!(found[0].title, "Jazz");
        assert_eq!(found[0].artist, "Norway · MP3 128 kbps");
        assert!(server.join().unwrap()[0].contains("search?name=jazz+%26+co&limit=200&offset=0"));
        session.set_favorite("http://a/x", true).unwrap();
        session
            .set_favorite("https://www.b.example/live", true)
            .unwrap();
        let (saved, _) = find("").unwrap();
        assert_eq!(saved[0].title, "b.example");
        assert!(saved[1].title == "Jazz" && saved[1].favorite);
        assert_eq!(radio.changed().unwrap().len(), 2);
        session.set_favorite("http://a/x", false).unwrap();
        assert_eq!(radio.changed().unwrap()[0].name, "b.example");
        assert_eq!(radio.changed(), None);
        // An address needs no directory.
        assert_eq!(find("http://c:8000/").unwrap().0[0].id, "http://c:8000/");
        assert!(session.saved_track(SCOPE, "http://a/x").is_some());
        assert!(session.saved_track(SCOPE, "/a/x").is_none());
    }

    #[test]
    fn playlists_lead_to_the_program() {
        assert_eq!(
            first_address("[playlist]\nFile1=http://a/b\n").unwrap(),
            "http://a/b"
        );
        assert_eq!(
            first_address("#EXTM3U\n#EXTINF:-1,http\nhttps://c/\n").unwrap(),
            "https://c/"
        );
        assert_eq!(
            first_address("#EXT-X-VERSION:3\nhttp://a/").unwrap_err(),
            UNSUPPORTED
        );
        assert!(first_address("nothing").is_err());
        assert_eq!(
            title(b"StreamTitle='It's on';StreamUrl='';\0\0").unwrap(),
            "It's on"
        );
        assert_eq!(title(b"StreamTitle='Caf\xe9';").unwrap(), "Café");
        assert_eq!(title(b"\0\0"), None);
    }

    #[test]
    fn titles_are_taken_out_of_the_sound() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/live", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for number in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 1024];
                let size = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..size]).to_lowercase();
                assert!(request.contains("icy-metadata: 1"));
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nicy-metaint: 4\r\nConnection: close\r\n\r\n").unwrap();
                stream.write_all(b"abcd\x02StreamTitle='One';").unwrap();
                stream.write_all(&[0; 32 - 18]).unwrap();
                write!(stream, "ef{number}h").unwrap();
            }
        });
        let session = Session::radio(Arc::new(Radio::new(Vec::new()).unwrap()));
        let transfer = Transfer::default();
        let mut stream = session.stream(&url, transfer.clone()).unwrap();
        assert_eq!((stream.byte_len(), stream.mime()), (None, "audio/mpeg"));
        // The second part comes from a new connection.
        let mut sound = [0; 16];
        stream.read_exact(&mut sound).unwrap();
        assert_eq!(&sound, b"abcdef0habcdef1h");
        assert_eq!(transfer.title().as_deref(), Some("One"));
        assert_eq!(transfer.title(), None);
        server.join().unwrap();
        transfer.cancel();
        assert!(stream.read(&mut sound).is_err() && !transfer.failed());
    }
}
