//! Blocking requests for the I/O worker. Credentials stay in the adapter.

mod bookshelf;
pub mod browser;
pub mod cast;
mod catalog;
mod mpd;
pub use catalog::{Cursor, Library};
pub use mpd::Mpd;
mod oauth;
pub use oauth::{OAuth, OAuthTokens};
mod activity;
mod artist;
mod headphones;
mod local;
mod lyrics;
mod mix;
mod musicbrainz;
mod playlist;
mod plex;
mod queue;
mod radio;
mod remote;
mod roon;
mod saved;
mod scrobble;
mod services;
mod stream;
mod webdav;
pub use webdav::{AUDIO, webdav};
#[cfg(test)]
mod tests;

pub use activity::Play;
pub use bookshelf::{Book, Chapter, audiobookshelf};
pub use ferrodeck_provider_core::{Gain, Service, Track};
pub use headphones::{Headphone, find_headphones, headphone_index};
pub use local::{Local, LocalTrack, Marks, local_id, local_path};
pub use lyrics::find_lyrics;
pub use mix::{Mix, MixOrder};
pub use musicbrainz::{Release, find_releases};
pub use playlist::{ServerPlaylist, playlist_service};
pub use plex::{PlexChallenge, begin_plex, restore_plex};
pub use queue::SharedQueue;
pub use radio::{Radio, Station};
pub use remote::{Remote, RemoteTrack, Transport, Zone};
pub use roon::Roon;
pub use saved::{Credential, restore};
pub use scrobble::{LastFmLogin, MadeFor, Refused, Scrobbler, Tune, begin_last_fm};
pub use services::SERVICES;
use stream::Reduced;
pub use stream::{AudioStream, Ready, Transfer};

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

fn lan_endpoint(server: &str) -> Result<std::net::SocketAddrV4, String> {
    server
        .trim()
        .parse::<std::net::SocketAddrV4>()
        .ok()
        .filter(|s| s.port() != 0 && (s.ip().is_private() || s.ip().is_loopback()))
        .ok_or_else(|| "Enter a private IPv4 address and port.".into())
}

#[derive(Clone)]
struct Server {
    client: Client,
    base: Url,
}

impl Server {
    fn new(address: &str) -> Result<Self, String> {
        Self::from_address(address, false)
    }

    fn from_address(address: &str, allow_private_http: bool) -> Result<Self, String> {
        let address = address.trim();
        let mut base = Url::parse(address).map_err(|_| SERVER)?;
        let host = base.host_str().ok_or(SERVER)?;
        let local = matches!(host, "127.0.0.1" | "[::1]" | "localhost")
            || (allow_private_http
                && host
                    .parse::<std::net::Ipv4Addr>()
                    .is_ok_and(|ip| ip.is_private())
                && strip_http(address).and_then(|s| s.split(['/', ':']).next()) == Some(host));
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
            .retry(reqwest::retry::never())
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

fn strip_http(address: &str) -> Option<&str> {
    address
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("http://"))
        .map(|_| &address[7..])
}

const MAX_BODY: u64 = 2 * 1024 * 1024;

fn bytes(response: Response) -> Result<Vec<u8>, String> {
    limited(response, MAX_BODY)
}

fn limited(response: Response, max: u64) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::new();
    response
        .take(max + 1)
        .read_to_end(&mut buffer)
        .map_err(|_| INVALID)?;
    if buffer.len() as u64 > max {
        return Err("Server response too large.".into());
    }
    Ok(buffer)
}

fn json(request: RequestBuilder) -> Result<Value, String> {
    json_limited(request, MAX_BODY)
}

fn json_limited(request: RequestBuilder, max: u64) -> Result<Value, String> {
    serde_json::from_slice(&limited(send(request)?, max)?).map_err(|_| INVALID.into())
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

fn decibels(field: &Value) -> Option<f32> {
    let value = match field.as_str() {
        Some(text) => text.trim().parse().ok()?,
        None => field.as_f64()? as f32,
    };
    value.is_finite().then_some(value)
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
    Local(Arc<Local>),
    Radio(Arc<Radio>),
    WebDav {
        user: String,
        password: zeroize::Zeroizing<String>,
    },
    Plex(plex::Account),
    MediaBrowser {
        headers: HeaderMap,
        user: String,
    },
    Audiobookshelf(bookshelf::Account),
    Subsonic {
        service: &'static str,
        auth: SubsonicAuth,
    },
}

enum SubsonicAuth {
    Key(String),
    Account { username: String, password: String },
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
    connect(server, "Navidrome", "", api_key)
}

pub fn airsonic(server: &str, username: &str, password: &str) -> Result<Session, String> {
    if username.trim().is_empty() {
        return Err("Username or password missing.".into());
    }
    connect(server, "Airsonic", username, password)
}

/// An empty username selects API key authentication.
pub fn opensubsonic(server: &str, username: &str, secret: &str) -> Result<Session, String> {
    connect(server, "OpenSubsonic", username, secret)
}

const SUBSONIC_PARAMS: [(&str, &str); 3] = [("v", "1.15.0"), ("c", "FerroDeck"), ("f", "json")];

fn connect(
    server: &str,
    service: &'static str,
    username: &str,
    secret: &str,
) -> Result<Session, String> {
    let auth = if username.is_empty() {
        if secret.trim().is_empty() {
            return Err("API key required.".into());
        }
        SubsonicAuth::Key(secret.trim().into())
    } else {
        if username.trim().is_empty() || secret.is_empty() {
            return Err("Username or password missing.".into());
        }
        SubsonicAuth::Account {
            username: username.into(),
            password: secret.into(),
        }
    };
    let server = Server::new(server)?;
    if service == "OpenSubsonic" {
        // This endpoint is public. Discover form support before sending any credentials.
        let data = json(
            server
                .client
                .get(server.url("rest/getOpenSubsonicExtensions.view"))
                .query(&SUBSONIC_PARAMS),
        )?;
        let response = &data["subsonic-response"];
        let extensions = response["openSubsonicExtensions"]
            .as_array()
            .filter(|_| response["status"] == "ok")
            .ok_or(INVALID)?;
        let supports = |name: &str| {
            extensions.iter().any(|entry| {
                entry["name"] == name
                    && entry["versions"]
                        .as_array()
                        .is_some_and(|versions| versions.iter().any(|v| v == 1))
            })
        };
        if !supports("formPost") {
            return Err("This server does not advertise OpenSubsonic formPost v1.".into());
        }
        if matches!(auth, SubsonicAuth::Key(_)) && !supports("apiKeyAuthentication") {
            return Err(
                "This server does not advertise API key support. Use a username and password."
                    .into(),
            );
        }
    }
    let session = Session {
        server,
        login: Arc::new(Login::Subsonic { service, auth }),
    };
    session.subsonic_json("ping", &[])?;
    Ok(session)
}

impl Session {
    fn subsonic(&self, method: &str, args: &[(&str, &str)]) -> RequestBuilder {
        let mut form = SUBSONIC_PARAMS.to_vec();
        let (salt, token);
        let Login::Subsonic { auth, .. } = &*self.login else {
            unreachable!()
        };
        match auth {
            SubsonicAuth::Key(key) => form.push(("apiKey", key)),
            SubsonicAuth::Account { username, password } => {
                // Subsonic requires MD5 and a new salt per request.
                salt = Uuid::new_v4().simple().to_string();
                let hash = Md5::new()
                    .chain_update(password)
                    .chain_update(&salt)
                    .finalize();
                token = format!("{:032x}", u128::from_be_bytes(hash.into()));
                form.extend([("u", username.as_str()), ("t", &token), ("s", &salt)]);
            }
        }
        form.extend_from_slice(args);
        self.server
            .client
            .post(self.server.url(&format!("rest/{method}.view")))
            .form(&form)
    }

    fn subsonic_json(&self, method: &str, args: &[(&str, &str)]) -> Result<Value, String> {
        self.subsonic_limited(method, args, MAX_BODY)
    }

    fn subsonic_limited(
        &self,
        method: &str,
        args: &[(&str, &str)],
        max: u64,
    ) -> Result<Value, String> {
        let mut data = json_limited(self.subsonic(method, args), max)?;
        let response = data.get_mut("subsonic-response").ok_or(INVALID)?;
        if response["status"] != "ok" {
            return Err(
                "Subsonic request rejected. Check your credentials and server version.".into(),
            );
        }
        Ok(response.take())
    }

    /// Saved IDs may fall outside the current catalog page.
    pub fn saved_track(&self, scope: &str, id: &str) -> Option<Track> {
        if id.len() > 256
            && !matches!(
                &*self.login,
                Login::WebDav { .. } | Login::Local(_) | Login::Radio(_)
            )
            || (scope != self.cache_scope() && !self.legacy_scope(scope))
        {
            return None;
        }
        let valid = match &*self.login {
            Login::Local(_) => local_path(id).is_some(),
            Login::Radio(_) => radio::address(id),
            Login::WebDav { .. } => webdav::audio_path(id).is_ok(),
            Login::Plex(_) => plex::track_id(id),
            Login::MediaBrowser { .. } => media_browser_id(id),
            Login::Audiobookshelf(_) | Login::Subsonic { .. } => path_id(id).is_ok(),
        };
        valid.then(|| Track {
            id: id.into(),
            cover_id: (matches!(&*self.login, Login::Plex(_)) && !id.starts_with('/'))
                .then(|| format!("/library/metadata/{id}/thumb")),
            ..Track::default()
        })
    }

    fn media(&self, id: &str, size: Option<u32>, start: u64) -> Result<Response, String> {
        self.reduced(id, size, start, None)
    }

    fn reduced(
        &self,
        id: &str,
        size: Option<u32>,
        start: u64,
        less: Option<Reduced>,
    ) -> Result<Response, String> {
        let cover = size.is_some();
        let request = match &*self.login {
            Login::Local(_) | Login::Radio(_) => return Err(INVALID.into()),
            Login::WebDav { user, password } => {
                if cover {
                    return Err(INVALID.into());
                }
                let url = webdav::file_url(&self.server, id)?;
                self.server
                    .client
                    .get(url)
                    .basic_auth(user, Some(password.as_str()))
            }
            Login::Audiobookshelf(account) => account.media(&self.server, id, cover)?,
            Login::Plex(library) => library.media(&self.server, id, cover)?,
            Login::MediaBrowser { headers, .. } => {
                if !media_browser_id(id) {
                    return Err(INVALID.into());
                }
                let path = if let Some(size) = size {
                    format!("Items/{id}/Images/Primary?maxWidth={size}&maxHeight={size}&format=Jpg")
                } else if let Some(Reduced { kbps, from }) = less {
                    // The server answers equal requests with the same file, whatever the start.
                    format!(
                        "Audio/{id}/stream.opus?audioCodec=opus&audioBitRate={}&startTimeTicks={}\
                         &playSessionId={}",
                        kbps * 1000,
                        (from * 1e7) as u64,
                        uuid::Uuid::new_v4().simple()
                    )
                } else {
                    format!("Audio/{id}/stream?static=true")
                };
                self.server
                    .client
                    .get(self.server.url(&path))
                    .headers(headers.clone())
            }
            _ if let Some(size) = size => {
                self.subsonic("getCoverArt", &[("id", id), ("size", &size.to_string())])
            }
            _ if let Some(Reduced { kbps, from }) = less => self.subsonic(
                "stream",
                &[
                    ("id", id),
                    ("format", "opus"),
                    ("maxBitRate", &kbps.to_string()),
                    ("timeOffset", &(from as u64).to_string()),
                ],
            ),
            _ => self.subsonic("stream", &[("id", id), ("format", "raw")]),
        };
        let request = if cover {
            request
        } else {
            request.header(reqwest::header::RANGE, format!("bytes={start}-"))
        };
        let response = match &*self.login {
            Login::Audiobookshelf(account) => account.request(&self.server, request)?,
            Login::Plex(account) => account.request(&self.server, request)?,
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
        self.thumbnail(id, 512)
    }

    pub fn thumbnail(&self, id: &str, size: u32) -> Result<Vec<u8>, String> {
        if let Login::Local(files) = &*self.login {
            return files.picture(id, size);
        }
        bytes(self.media(id, Some(size.clamp(1, 512)), 0)?)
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
