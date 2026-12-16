//! Blocking requests for the I/O worker. Credentials stay in the adapter.

mod bookshelf;
mod oauth;
pub use oauth::{OAuth, OAuthTokens};
mod plex;
mod remote;
mod roon;
mod services;
mod stream;
#[cfg(test)]
mod tests;

pub use bookshelf::{Book, Chapter, audiobookshelf};
pub use ferrodeck_provider_core::{Service, Track};
pub use plex::{PlexChallenge, begin_plex};
pub use remote::{Remote, Transport, Zone};
pub use roon::Roon;
pub use services::SERVICES;
pub use stream::{AudioStream, Transfer};

use md5::{Digest, Md5};
use reqwest::{
    Url,
    blocking::{Client, RequestBuilder, Response},
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue},
    redirect::Policy,
};
use serde_json::{Value, json};
use std::{
    io::Read,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const INVALID: &str = "Invalid server response.";
const SERVER: &str = "Enter an HTTPS server address without credentials, parameters or a fragment.";
const LIMIT: usize = 200;

#[derive(Clone)]
struct Server {
    client: Client,
    base: Url,
}

impl Server {
    fn new(address: &str) -> Result<Self, String> {
        Self::from_address(address, false)
    }

    fn from_address(address: &str, volumio: bool) -> Result<Self, String> {
        let address = address.trim();
        let mut base = Url::parse(address).map_err(|_| SERVER)?;
        let host = base.host_str().ok_or(SERVER)?;
        let local = matches!(host, "127.0.0.1" | "[::1]" | "localhost")
            || (volumio
                && host
                    .parse::<std::net::Ipv4Addr>()
                    .is_ok_and(|ip| ip.is_private())
                && address
                    .strip_prefix("http://")
                    .and_then(|s| s.split(['/', ':']).next())
                    == Some(host));
        if !(base.scheme() == "https" || (local && base.scheme() == "http"))
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err(SERVER.into());
        }
        base.path_segments_mut()
            .map_err(|_| SERVER)?
            .pop_if_empty()
            .push("");
        let client = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| "Could not start HTTP client.")?;
        Ok(Self { client, base })
    }

    // Only append fixed routes and validated IDs to the base URL.
    fn url(&self, path: &str) -> Url {
        self.base.join(path).expect("internal API route")
    }
}

fn perform(request: RequestBuilder) -> Result<Response, String> {
    // Network errors can include the full URL with the Quick Connect secret.
    request
        .send()
        .map_err(|_| "Could not reach the server. Check the address and certificate.".into())
}

fn send(request: RequestBuilder) -> Result<Response, String> {
    checked(perform(request)?)
}

fn checked(response: Response) -> Result<Response, String> {
    match response.status().as_u16() {
        200 | 201 | 204 => Ok(response),
        401 | 403 => Err("Access denied. Check your sign-in details and permissions.".into()),
        300..=399 => Err("Redirect refused. Enter the direct server address.".into()),
        status => Err(format!("Server returned HTTP {status}.")),
    }
}

fn bytes(response: Response) -> Result<Vec<u8>, String> {
    const MAX: u64 = 2 * 1024 * 1024;
    let mut buffer = Vec::new();
    response
        .take(MAX + 1)
        .read_to_end(&mut buffer)
        .map_err(|_| INVALID)?;
    if buffer.len() as u64 > MAX {
        return Err("Server response too large.".into());
    }
    Ok(buffer)
}

fn json(request: RequestBuilder) -> Result<Value, String> {
    serde_json::from_slice(&bytes(send(request)?)?).map_err(|_| INVALID.into())
}

fn required(field: &Value) -> Result<&str, String> {
    field
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| INVALID.into())
}

fn path_id(id: &str) -> Result<&str, String> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(INVALID.into());
    }
    Ok(id)
}

fn media_browser_id(id: &str) -> bool {
    id.bytes().any(|c| c.is_ascii_hexdigit())
        && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
}

fn positive(field: &Value) -> Option<u32> {
    let value = match field.as_str() {
        Some(text) => text.parse().ok()?,
        None => u32::try_from(field.as_u64()?).ok()?,
    };
    (value > 0).then_some(value)
}

fn names(entries: &Value) -> Option<String> {
    let names = entries
        .as_array()?
        .iter()
        .filter_map(|entry| {
            entry
                .as_str()
                .or_else(|| entry["name"].as_str())
                .or_else(|| entry["Name"].as_str())
                .or_else(|| entry["tag"].as_str())
        })
        .filter(|name| !name.trim().is_empty())
        .collect::<Vec<_>>();
    (!names.is_empty()).then(|| names.join(", "))
}

pub struct Challenge {
    pub code: String,
    server: Server,
    auth: String,
    secret: String,
    started: Instant,
}

fn device(scheme: &str) -> String {
    format!(
        r#"{scheme} Client="FerroDeck", Device="Desktop", DeviceId="{}", Version="{}""#,
        Uuid::new_v4().simple(),
        env!("CARGO_PKG_VERSION")
    )
}

fn sensitive(value: &str) -> Result<HeaderValue, String> {
    let mut header = HeaderValue::from_str(value).map_err(|_| INVALID)?;
    header.set_sensitive(true);
    Ok(header)
}

pub fn begin(server: &str) -> Result<Challenge, String> {
    let server = Server::new(server)?;
    let auth = device("MediaBrowser");
    let result = json(
        server
            .client
            .post(server.url("QuickConnect/Initiate"))
            .header(AUTHORIZATION, &auth),
    )?;
    let code = required(&result["Code"])?;
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID.into());
    }
    Ok(Challenge {
        code: code.into(),
        server,
        auth,
        secret: required(&result["Secret"])?.into(),
        started: Instant::now(),
    })
}

impl Challenge {
    pub fn poll(&self) -> Result<Option<Session>, String> {
        if self.started.elapsed() >= Duration::from_secs(300) {
            return Err("Quick Connect code expired.".into());
        }
        let server = &self.server;
        let state = json(
            server
                .client
                .get(server.url("QuickConnect/Connect"))
                .header(AUTHORIZATION, &self.auth)
                .query(&[("secret", &self.secret)]),
        )?;
        if !state["Authenticated"].as_bool().ok_or(INVALID)? {
            return Ok(None);
        }
        let result = json(
            server
                .client
                .post(server.url("Users/AuthenticateWithQuickConnect"))
                .header(AUTHORIZATION, &self.auth)
                .json(&json!({"Secret": self.secret})),
        )?;
        let token = required(&result["AccessToken"])?;
        if token.contains(['"', '\\', ',']) {
            return Err(INVALID.into());
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            sensitive(&format!(r#"{}, Token="{}""#, self.auth, token))?,
        );
        Ok(Some(Session {
            server: server.clone(),
            login: Arc::new(Login::MediaBrowser {
                headers,
                user: required(&result["User"]["Id"])?.into(),
            }),
        }))
    }
}

enum Login {
    Plex(plex::Library),
    MediaBrowser { headers: HeaderMap, user: String },
    Audiobookshelf(bookshelf::Account),
    Navidrome(String),
    Airsonic { username: String, password: String },
}

#[derive(Clone)]
pub struct Session {
    server: Server,
    login: Arc<Login>,
}

pub fn emby(server: &str, username: &str, password: &str) -> Result<Session, String> {
    if username.trim().is_empty() {
        return Err("Username required.".into());
    }
    let mut server = Server::new(server)?;
    if !server.base.path().to_ascii_lowercase().ends_with("/emby/") {
        server.base = server.url("emby/");
    }
    let auth = device("Emby");
    let result = json(
        server
            .client
            .post(server.url("Users/AuthenticateByName"))
            .header(AUTHORIZATION, &auth)
            .json(&json!({"Username": username, "Pw": password})),
    )?;
    let user = required(&result["User"]["Id"])?;
    if !user.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err(INVALID.into());
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        sensitive(&format!(r#"{auth}, UserId="{user}""#))?,
    );
    headers.insert(
        "X-Emby-Token",
        sensitive(required(&result["AccessToken"])?)?,
    );
    Ok(Session {
        server,
        login: Arc::new(Login::MediaBrowser {
            headers,
            user: user.into(),
        }),
    })
}

pub fn navidrome(server: &str, api_key: &str) -> Result<Session, String> {
    if api_key.trim().is_empty() {
        return Err("API key required.".into());
    }
    connect(server, Login::Navidrome(api_key.trim().into()))
}

pub fn airsonic(server: &str, username: &str, password: &str) -> Result<Session, String> {
    if username.trim().is_empty() || password.is_empty() {
        return Err("Username or password missing.".into());
    }
    connect(
        server,
        Login::Airsonic {
            username: username.into(),
            password: password.into(),
        },
    )
}

fn connect(server: &str, login: Login) -> Result<Session, String> {
    let session = Session {
        server: Server::new(server)?,
        login: Arc::new(login),
    };
    session.subsonic_json("ping", &[])?;
    Ok(session)
}

impl Session {
    fn subsonic(&self, method: &str, args: &[(&str, &str)]) -> RequestBuilder {
        let mut form = vec![("v", "1.15.0"), ("c", "FerroDeck"), ("f", "json")];
        let (salt, token);
        match &*self.login {
            Login::Navidrome(key) => form.push(("apiKey", key)),
            Login::Airsonic { username, password } => {
                // Subsonic requires MD5 and a new salt per request.
                salt = Uuid::new_v4().simple().to_string();
                let hash = Md5::new()
                    .chain_update(password)
                    .chain_update(&salt)
                    .finalize();
                token = format!("{:032x}", u128::from_be_bytes(hash.into()));
                form.extend([("u", username.as_str()), ("t", &token), ("s", &salt)]);
            }
            _ => unreachable!(),
        }
        form.extend_from_slice(args);
        self.server
            .client
            .post(self.server.url(&format!("rest/{method}.view")))
            .form(&form)
    }

    fn subsonic_json(&self, method: &str, args: &[(&str, &str)]) -> Result<Value, String> {
        let mut data = json(self.subsonic(method, args))?;
        let response = data.get_mut("subsonic-response").ok_or(INVALID)?;
        if response["status"] != "ok" {
            return Err(
                "Subsonic request rejected. Check your credentials and server version.".into(),
            );
        }
        Ok(response.take())
    }

    pub fn tracks(&self) -> Result<Vec<Track>, String> {
        let limit = LIMIT.to_string();
        let data;
        let list = match &*self.login {
            Login::Audiobookshelf(account) => return account.tracks(&self.server),
            Login::Plex(library) => return library.tracks(&self.server),
            Login::MediaBrowser { headers, user } => {
                data = json(
                    self.server
                        .client
                        .get(self.server.url("Items"))
                        .headers(headers.clone())
                        .query(&[
                            ("userId", user.as_str()),
                            ("recursive", "true"),
                            ("includeItemTypes", "Audio"),
                            ("fields", "Genres,MediaStreams"),
                            ("limit", &limit),
                            ("sortBy", "DateCreated"),
                            ("sortOrder", "Descending"),
                        ]),
                )?;
                &data["Items"]
            }
            Login::Navidrome(_) => {
                data = self.subsonic_json(
                    "search3",
                    &[
                        ("query", ""),
                        ("artistCount", "0"),
                        ("albumCount", "0"),
                        ("songCount", &limit),
                    ],
                )?;
                &data["searchResult3"]["song"]
            }
            Login::Airsonic { .. } => {
                data = self.subsonic_json("getRandomSongs", &[("size", &limit)])?;
                &data["randomSongs"]["song"]
            }
        };
        if list.is_null() && !matches!(*self.login, Login::MediaBrowser { .. }) {
            return Ok(Vec::new());
        }
        list.as_array()
            .ok_or(INVALID)?
            .iter()
            .take(LIMIT)
            .map(|item| {
                if matches!(*self.login, Login::MediaBrowser { .. }) {
                    let id = required(&item["Id"])?;
                    let audio = item["MediaStreams"]
                        .as_array()
                        .and_then(|streams| streams.iter().find(|s| s["Type"] == "Audio"))
                        .unwrap_or(&Value::Null);
                    let cover = if item["ImageTags"]["Primary"].is_string() {
                        Some(id)
                    } else {
                        item["AlbumId"].as_str()
                    };
                    Ok(Track {
                        id: id.into(),
                        title: required(&item["Name"])?.into(),
                        album: item["Album"].as_str().unwrap_or_default().into(),
                        artist: names(&item["Artists"])
                            .or_else(|| names(&item["ArtistItems"]))
                            .unwrap_or_else(|| {
                                item["AlbumArtist"].as_str().unwrap_or_default().into()
                            }),
                        cover_id: cover.map(str::to_owned),
                        number: positive(&item["IndexNumber"]),
                        year: positive(&item["ProductionYear"]),
                        genre: names(&item["Genres"]).or_else(|| names(&item["GenreItems"])),
                        bit_depth: positive(&audio["BitDepth"]),
                        bitrate_kbps: positive(&audio["BitRate"])
                            .map(|v| v / 1000)
                            .filter(|v| *v > 0),
                    })
                } else {
                    Ok(Track {
                        id: match item["id"].as_u64() {
                            Some(n) => n.to_string(),
                            None => required(&item["id"])?.into(),
                        },
                        title: required(&item["title"])?.into(),
                        artist: item["displayArtist"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .or_else(|| names(&item["artists"]))
                            .unwrap_or_else(|| item["artist"].as_str().unwrap_or_default().into()),
                        album: item["album"].as_str().unwrap_or_default().into(),
                        cover_id: item["coverArt"].as_str().map(str::to_owned),
                        number: positive(&item["track"]),
                        year: positive(&item["year"]),
                        genre: names(&item["genres"])
                            .or_else(|| item["genre"].as_str().map(str::to_owned)),
                        bit_depth: positive(&item["bitDepth"]),
                        bitrate_kbps: positive(&item["bitRate"]),
                    })
                }
            })
            .collect()
    }

    /// Saved IDs may fall outside the current catalog page.
    pub fn saved_track(&self, scope: &str, id: &str) -> Option<Track> {
        if scope != self.cache_scope() || id.len() > 256 {
            return None;
        }
        let valid = match &*self.login {
            Login::Plex(_) => plex::media_key(id, false),
            Login::MediaBrowser { .. } => media_browser_id(id),
            Login::Audiobookshelf(_) | Login::Navidrome(_) | Login::Airsonic { .. } => {
                path_id(id).is_ok()
            }
        };
        valid.then(|| Track {
            id: id.into(),
            ..Track::default()
        })
    }

    fn media(&self, id: &str, cover: bool, start: u64) -> Result<Response, String> {
        let request = match &*self.login {
            Login::Audiobookshelf(account) => account.media(&self.server, id, cover)?,
            Login::Plex(library) => library.media(&self.server, id, cover)?,
            Login::MediaBrowser { headers, .. } => {
                if !media_browser_id(id) {
                    return Err(INVALID.into());
                }
                let path = if cover {
                    format!("Items/{id}/Images/Primary?maxWidth=512&maxHeight=512&format=Jpg")
                } else {
                    format!("Audio/{id}/stream?static=true")
                };
                self.server
                    .client
                    .get(self.server.url(&path))
                    .headers(headers.clone())
            }
            _ if cover => self.subsonic("getCoverArt", &[("id", id), ("size", "512")]),
            _ => self.subsonic("stream", &[("id", id), ("format", "raw")]),
        };
        let request = if cover {
            request
        } else {
            request.header(reqwest::header::RANGE, format!("bytes={start}-"))
        };
        let response = match &*self.login {
            Login::Audiobookshelf(account) => account.request(&self.server, request)?,
            _ => perform(request)?,
        };
        let response = if !cover && response.status() == 206 {
            response
        } else {
            checked(response)?
        };
        let mime = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|value| value.split(';').next())
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !(mime.starts_with(if cover { "image/" } else { "audio/" })
            || mime == "application/octet-stream"
            || (!cover && mime == "application/ogg"))
        {
            return Err("No supported media received.".into());
        }
        Ok(response)
    }

    pub fn cover(&self, id: &str) -> Result<Vec<u8>, String> {
        bytes(self.media(id, true, 0)?)
    }

    /// Disconnect Plex and Subsonic locally, then drop every session clone.
    pub fn logout(&self) -> Result<(), String> {
        match &*self.login {
            Login::Audiobookshelf(account) => return account.logout(&self.server),
            Login::MediaBrowser { headers, .. } => {
                send(
                    self.server
                        .client
                        .post(self.server.url("Sessions/Logout"))
                        .headers(headers.clone()),
                )?;
            }
            _ => {}
        }
        Ok(())
    }
}
