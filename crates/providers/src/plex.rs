//! Plex PIN and registered device sign-in. Only owned servers with direct TLS.
use super::*;
use crate::browser::{LibraryItem, LibraryView};
use crate::catalog::{Page, item_id};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use std::{
    collections::BTreeMap,
    net::Ipv4Addr,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const CLOUD: &str = "https://clients.plex.tv/api/v2/";
const REFRESH_PAUSE: Duration = Duration::from_secs(60);

struct Device {
    cloud: Server,
    client_id: String,
    key: Ed25519KeyPair,
}

pub struct PlexChallenge {
    pub code: String,
    device: Arc<Device>,
    credential: Zeroizing<Vec<u8>>,
    id: u64,
    expires: Instant,
}

fn headers(client_id: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("X-Plex-Product", HeaderValue::from_static("FerroDeck"));
    headers.insert(
        "X-Plex-Client-Identifier",
        HeaderValue::from_str(client_id).expect("UUID"),
    );
    headers.insert(
        "X-Plex-Version",
        HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
    );
    headers
}

pub fn begin_plex() -> Result<PlexChallenge, String> {
    PlexChallenge::new(Server::new(CLOUD)?)
}

/// Restore the registered device from the host's secure credential store.
pub fn restore_plex(credential: &[u8]) -> Result<Vec<Session>, String> {
    Arc::new(Device::load(Server::new(CLOUD)?, credential)?).refresh()
}

impl Device {
    fn generate(cloud: Server) -> Result<(Self, Zeroizing<Vec<u8>>), String> {
        let mut credential = Zeroizing::new(Uuid::new_v4().as_bytes().to_vec());
        let seed = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| "Device key missing.")?;
        credential.extend_from_slice(seed.as_ref());
        Ok((Self::load(cloud, &credential)?, credential))
    }

    fn load(cloud: Server, credential: &[u8]) -> Result<Self, String> {
        let (id, seed) = credential.split_at_checked(16).ok_or(INVALID)?;
        let client_id = Uuid::from_slice(id)
            .map_err(|_| INVALID)?
            .simple()
            .to_string();
        let key = Ed25519KeyPair::from_pkcs8(seed).map_err(|_| "Invalid device key.")?;
        Ok(Self {
            cloud,
            client_id,
            key,
        })
    }

    fn device_jwt(&self, nonce: Option<&str>) -> Result<String, String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Check the system clock.")?
            .as_secs();
        let header = json!({"kid":self.client_id,"alg":"EdDSA","typ":"JWT"});
        let mut claims = json!({"aud":"plex.tv","iss":self.client_id,"iat":now,"exp":now+60});
        if let Some(nonce) = nonce {
            claims["nonce"] = json!(nonce);
            claims["scope"] = json!("username");
        }
        let message = format!(
            "{}.{}",
            BASE64.encode(header.to_string()),
            BASE64.encode(claims.to_string())
        );
        let signature = self.key.sign(message.as_bytes());
        Ok(format!("{message}.{}", BASE64.encode(signature.as_ref())))
    }

    fn refresh(self: &Arc<Self>) -> Result<Vec<Session>, String> {
        let nonce = json(
            self.cloud
                .client
                .get(self.cloud.url("auth/nonce"))
                .headers(headers(&self.client_id))
                .header("Accept", "application/json"),
        )?;
        let jwt = self.device_jwt(Some(required(&nonce["nonce"])?))?;
        let response = perform(
            self.cloud
                .client
                .post(self.cloud.url("auth/token"))
                .headers(headers(&self.client_id))
                .header("Accept", "application/json")
                .json(&json!({"jwt": jwt})),
        )?;
        if matches!(response.status().as_u16(), 401 | 403) {
            return Err(
                "Plex authorization expired. Forget the saved sign-in and request a new code."
                    .into(),
            );
        }
        let data: Value =
            serde_json::from_slice(&bytes(checked(response)?)?).map_err(|_| INVALID)?;
        self.connect(required(&data["auth_token"])?)
    }

    fn connect(self: &Arc<Self>, token: &str) -> Result<Vec<Session>, String> {
        let resources = json(
            self.cloud
                .client
                .get(self.cloud.url("resources?includeHttps=1"))
                .headers(headers(&self.client_id))
                .header("Accept", "application/json")
                .header("X-Plex-Token", sensitive(token)?),
        )?;
        sessions(&resources, self, |r| verify_server(r, &self.cloud.client))
    }
}

impl PlexChallenge {
    fn new(cloud: Server) -> Result<Self, String> {
        let (device, credential) = Device::generate(cloud)?;
        let pin = json(
            device
                .cloud
                .client
                .post(device.cloud.url("pins"))
                .headers(headers(&device.client_id))
                .header("Accept", "application/json")
                .json(&json!({"strong":false,"jwk":{
                    "kty":"OKP", "crv":"Ed25519", "alg":"EdDSA", "kid":device.client_id,
                    "x": BASE64.encode(device.key.public_key().as_ref())
                }})),
        )?;
        let code = required(&pin["code"])?;
        if code.len() != 4 || !code.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err("Plex did not return a four-digit PIN.".into());
        }
        let seconds = pin["expiresIn"].as_u64().unwrap_or(300).min(300);
        Ok(Self {
            id: pin["id"].as_u64().ok_or(INVALID)?,
            code: code.into(),
            device: Arc::new(device),
            credential,
            expires: Instant::now() + Duration::from_secs(seconds),
        })
    }

    /// Store only in the OS credential store, after successful authorization.
    pub fn credential(&self) -> &[u8] {
        &self.credential
    }

    pub fn poll(&self) -> Result<Option<Vec<Session>>, String> {
        if Instant::now() >= self.expires {
            return Err("Plex PIN expired.".into());
        }
        let state = json(
            self.device
                .cloud
                .client
                .get(self.device.cloud.url(&format!("pins/{}", self.id)))
                .headers(headers(&self.device.client_id))
                .header("Accept", "application/json")
                .query(&[("deviceJWT", self.device.device_jwt(None)?)]),
        )?;
        if state["id"] != self.id || state["code"] != self.code {
            return Err(INVALID.into());
        }
        if state["authToken"].is_null() {
            return Ok(None);
        }
        let token = required(&state["authToken"])?;
        self.device.connect(token).map(Some)
    }
}

fn sessions(
    resources: &Value,
    device: &Arc<Device>,
    verify: impl Fn(&Value) -> Result<Server, String>,
) -> Result<Vec<Session>, String> {
    let servers: Vec<_> = resources
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .filter(|r| {
            r["product"] == "Plex Media Server"
                && r["owned"] == true
                && r["presence"] == true
                && r["provides"]
                    .as_str()
                    .is_some_and(|s| s.split(',').any(|p| p.trim() == "server"))
        })
        .collect();
    let mut sessions = Vec::new();
    let mut failure = "None of your Plex servers are online.".to_owned();
    for (index, resource) in servers.iter().enumerate() {
        let session = verify(resource).and_then(|server| {
            // Send each media server only its own resource token.
            let mut headers = headers(&device.client_id);
            headers.insert(
                "X-Plex-Token",
                sensitive(required(&resource["accessToken"])?)?,
            );
            let name = (servers.len() > 1).then(|| {
                resource["name"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map_or_else(|| format!("Plex {}", index + 1), str::to_owned)
            });
            Ok(Session {
                server,
                login: Arc::new(Login::Plex(Account {
                    machine: required(&resource["clientIdentifier"])?.into(),
                    auth: Mutex::new(Auth::new(headers)),
                    device: Arc::clone(device),
                    name,
                    parts: Mutex::default(),
                })),
            })
        });
        match session {
            Ok(session) => sessions.push(session),
            Err(error) => failure = error,
        }
    }
    if sessions.is_empty() {
        return Err(failure);
    }
    Ok(sessions)
}

fn direct_url(connection: &Value) -> Option<Url> {
    if connection["protocol"] != "https" || connection["relay"] == true {
        return None;
    }
    let ip = connection["address"].as_str()?.parse::<Ipv4Addr>().ok()?;
    let port = u16::try_from(connection["port"].as_u64()?).ok()?;
    let url = Url::parse(connection["uri"].as_str()?).ok()?;
    let host = url.domain()?.strip_suffix(".plex.direct")?;
    let (address, domain) = host.split_once('.')?;
    if address != ip.to_string().replace('.', "-")
        || domain.len() != 32
        || !domain.bytes().all(|c| c.is_ascii_hexdigit())
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(port)
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url)
}

fn verify_server(resource: &Value, client: &Client) -> Result<Server, String> {
    let id = required(&resource["clientIdentifier"])?;
    let connections = resource["connections"].as_array().ok_or(INVALID)?;
    let mut urls: Vec<_> = connections
        .iter()
        .filter_map(|c| Some((c["local"] != true, direct_url(c)?)))
        .collect();
    urls.sort_by_key(|(remote, _)| *remote);
    for (_, base) in urls.into_iter().take(3) {
        let server = Server {
            client: client.clone(),
            base,
        };
        let request = client
            .get(server.url("identity"))
            .timeout(Duration::from_secs(5))
            .header("Accept", "application/json");
        if let Ok(identity) = json(request)
            && identity["MediaContainer"]["machineIdentifier"] == id
            && identity["MediaContainer"]["claimed"] == true
        {
            return Ok(server);
        }
    }
    Err("Could not verify a direct HTTPS connection to Plex.".into())
}

struct Auth {
    headers: HeaderMap,
    /// Last renewal and its error, so a rejected token does not contact plex.tv on every request.
    renewed: Option<(Instant, Option<String>)>,
}

impl Auth {
    fn new(headers: HeaderMap) -> Self {
        Self {
            headers,
            renewed: None,
        }
    }
}

pub(super) struct Account {
    pub(super) machine: String,
    auth: Mutex<Auth>,
    device: Arc<Device>,
    name: Option<String>,
    parts: Mutex<BTreeMap<String, String>>,
}

fn numeric(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

pub(super) fn media_key(key: &str, cover: bool) -> bool {
    if key.len() > 128 {
        return false;
    }
    match key.split('/').collect::<Vec<_>>().as_slice() {
        ["", "library", "metadata", id, "thumb"] => cover && numeric(id),
        ["", "library", "metadata", id, "thumb", stamp] => cover && numeric(id) && numeric(stamp),
        ["", "library", "parts", id, stamp, file] => {
            !cover
                && numeric(id)
                && numeric(stamp)
                && file.strip_prefix("file.").is_some_and(|ext| {
                    !ext.is_empty() && ext.bytes().all(|c| c.is_ascii_alphanumeric())
                })
        }
        _ => false,
    }
}

pub(super) fn rating_key(id: &str) -> bool {
    id.len() <= 20 && numeric(id)
}

pub(super) fn track_id(id: &str) -> bool {
    rating_key(id) || media_key(id, false)
}

fn audio_part(item: &Value) -> Option<&Value> {
    let [part] = item["Media"][0]["Part"].as_array()?.as_slice() else {
        return None;
    };
    media_key(part["key"].as_str()?, false).then_some(part)
}

fn cover(item: &Value) -> Option<String> {
    [&item["thumb"], &item["parentThumb"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|key| media_key(key, true))
        .map(str::to_owned)
}

impl Account {
    pub(super) fn request(
        &self,
        server: &Server,
        request: RequestBuilder,
    ) -> Result<Response, String> {
        let headers = self.auth.lock().map_err(|_| INVALID)?.headers.clone();
        let first = request.try_clone().ok_or(INVALID)?;
        let response = perform(first.headers(headers.clone()))?;
        if !matches!(response.status().as_u16(), 401 | 498) {
            return Ok(response);
        }
        // The server refused the token before acting, so writes can be repeated as well.
        let mut auth = self.auth.lock().map_err(|_| INVALID)?;
        if auth.headers == headers {
            if let Some((at, error)) = &auth.renewed
                && at.elapsed() < REFRESH_PAUSE
            {
                return error.clone().map_or(Ok(response), Err);
            }
            let renewed = self.renew(server);
            auth.renewed = Some((Instant::now(), renewed.as_ref().err().cloned()));
            auth.headers = renewed?;
        }
        let retry = request.headers(auth.headers.clone());
        drop(auth);
        perform(retry)
    }

    /// Replace tokens, never the identity or destination of an in-flight request.
    fn renew(&self, server: &Server) -> Result<HeaderMap, String> {
        let sessions = self.device.refresh()?;
        let account = sessions
            .iter()
            .find_map(|s| match &*s.login {
                Login::Plex(a) if a.machine == self.machine && server.base == s.server.base => {
                    Some(a)
                }
                _ => None,
            })
            .ok_or(INVALID)?;
        Ok(account.auth.lock().map_err(|_| INVALID)?.headers.clone())
    }

    pub(super) fn data(&self, server: &Server, request: RequestBuilder) -> Result<Value, String> {
        let response = self.request(server, request.header("Accept", "application/json"))?;
        serde_json::from_slice(&bytes(checked(response)?)?).map_err(|_| INVALID.into())
    }

    pub(super) fn part(&self, server: &Server, id: &str) -> Result<String, String> {
        if !track_id(id) {
            return Err(INVALID.into());
        }
        if id.starts_with('/') {
            return Ok(id.into());
        }
        if let Some(key) = self.parts.lock().map_err(|_| INVALID)?.get(id) {
            return Ok(key.clone());
        }
        let request = server
            .client
            .get(server.url(&format!("library/metadata/{id}")));
        let data = self.data(server, request)?;
        let item = &data["MediaContainer"]["Metadata"][0];
        if item["type"] != "track" || item_id(&item["ratingKey"])? != id {
            return Err(INVALID.into());
        }
        let key = required(&audio_part(item).ok_or(INVALID)?["key"])?;
        self.remember_part(id, key)?;
        Ok(key.into())
    }

    /// Keep recent tracks one request away without retaining the whole catalog.
    fn remember_part(&self, id: &str, key: &str) -> Result<(), String> {
        let mut parts = self.parts.lock().map_err(|_| INVALID)?;
        if parts.len() >= 2 * LIMIT {
            parts.clear();
        }
        parts.insert(id.into(), key.into());
        Ok(())
    }

    /// The file may have been replaced. Look it up again on the next attempt.
    pub(super) fn forget_part(&self, id: &str) {
        if let Ok(mut parts) = self.parts.lock() {
            parts.remove(id);
        }
    }

    pub(super) fn libraries(&self, server: &Server) -> Result<Vec<Library>, String> {
        let data = self.data(server, server.client.get(server.url("library/sections")))?;
        let container = &data["MediaContainer"];
        let mut sections = Vec::new();
        let directories = match &container["Directory"] {
            Value::Array(rows) => rows,
            Value::Null if container["size"] == 0 => {
                return Err("No Plex music library found.".into());
            }
            _ => return Err(INVALID.into()),
        };
        for section in directories.iter().filter(|s| s["type"] == "artist") {
            let Ok(mut library) = Library::new(&section["key"], &section["title"], true) else {
                continue;
            };
            if !numeric(&library.id) {
                continue;
            }
            if let Some(server) = &self.name {
                library.name = format!("{server} · {}", library.name);
            }
            sections.push(library);
        }
        if sections.is_empty() {
            return Err("No Plex music library found.".into());
        }
        Ok(sections)
    }

    pub(super) fn browse(
        &self,
        server: &Server,
        section: &str,
        query: &str,
        cursor: &mut Cursor,
    ) -> Result<(Vec<Track>, bool), String> {
        let (_, tracks, more) =
            self.page(server, section, LibraryView::Tracks, "", query, cursor)?;
        Ok((tracks, more))
    }

    pub(super) fn page(
        &self,
        server: &Server,
        section: &str,
        view: LibraryView,
        parent: &str,
        query: &str,
        cursor: &mut Cursor,
    ) -> Result<Page, String> {
        if !numeric(section) {
            return Err(INVALID.into());
        }
        let (kind, number) = match view {
            LibraryView::Artists => ("artist", 8),
            LibraryView::Tracks | LibraryView::Favorites | LibraryView::Playlist => ("track", 10),
            LibraryView::Genres => ("genre", 0),
            _ => ("album", 9),
        };
        let all = |rest: &str| format!("library/sections/{section}/all?type={number}&{rest}");
        let path = if view == LibraryView::Genres {
            format!("library/sections/{section}/genre?type=9")
        } else if view == LibraryView::Genre && numeric(parent) {
            all(&format!("sort=titleSort&genre={parent}"))
        } else if parent.is_empty() {
            all(match view {
                LibraryView::Newest => "sort=addedAt:desc",
                LibraryView::Recent => "sort=lastViewedAt:desc",
                LibraryView::Frequent => "sort=viewCount:desc",
                LibraryView::Random => "sort=random",
                // More than nine of ten points is the heart in Plex apps.
                LibraryView::Favorites => "sort=titleSort&userRating>>=9",
                _ => "sort=title",
            })
        } else if numeric(parent) && view != LibraryView::Artists {
            // PMS orders album children by disc and track, including across pages.
            format!("library/metadata/{parent}/children")
        } else {
            return Err(INVALID.into());
        };
        let mut request = server
            .client
            .get(server.url(&path))
            .header("X-Plex-Container-Start", cursor.offset.to_string())
            .header("X-Plex-Container-Size", LIMIT.to_string());
        if !query.is_empty() && view != LibraryView::Tracks {
            request = request.query(&[("title", query)]);
        } else if !query.is_empty() {
            request = request.query(&[
                ("push", "1"),
                ("title", query),
                ("or", "1"),
                ("artist.title", query),
                ("or", "1"),
                ("album.title", query),
                ("pop", "1"),
            ]);
        }
        let data = self.data(server, request)?;
        let container = &data["MediaContainer"];
        if !container["librarySectionID"].is_null()
            && item_id(&container["librarySectionID"])? != section
        {
            return Err(INVALID.into());
        }
        if container["size"] == 0 && container["Metadata"].is_null() {
            return Ok((Vec::new(), Vec::new(), false));
        }
        if view == LibraryView::Genres {
            let genres = container["Directory"].as_array().ok_or(INVALID)?.iter();
            let genres = genres.map(|genre| {
                let id = item_id(&genre["key"])?;
                Ok(LibraryItem {
                    id: Some(id).filter(|id| numeric(id)).ok_or(INVALID)?,
                    title: required(&genre["title"])?.into(),
                    subtitle: String::new(),
                    cover_id: None,
                    library_index: 0,
                })
            });
            return Ok((genres.collect::<Result<_, String>>()?, Vec::new(), false));
        }
        let items = container["Metadata"].as_array().ok_or(INVALID)?;
        let mut groups = Vec::new();
        let mut tracks = Vec::new();
        for item in items {
            if item["type"].as_str().is_some_and(|t| t != kind) {
                continue;
            }
            if !view.is_tracks() {
                let id = item_id(&item["ratingKey"])?;
                if !numeric(&id) {
                    return Err(INVALID.into());
                }
                let year = positive(&item["year"]).map(|n| n.to_string());
                groups.push(LibraryItem {
                    id,
                    library_index: 0,
                    title: required(&item["title"])?.into(),
                    subtitle: [item["parentTitle"].as_str(), year.as_deref()]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · "),
                    cover_id: cover(item),
                });
                continue;
            }
            tracks.extend(self.track(item)?);
        }
        let more = cursor.advance(items, &container["totalSize"])?;
        Ok((groups, tracks, more && view != LibraryView::Random))
    }

    fn track(&self, item: &Value) -> Result<Option<Track>, String> {
        let Some(part) = audio_part(item) else {
            return Ok(None);
        };
        let key = required(&part["key"])?;
        let id = if let Ok(id) = item_id(&item["ratingKey"])
            && rating_key(&id)
        {
            self.remember_part(&id, key)?;
            id
        } else {
            key.into()
        };
        let audio = part["Stream"]
            .as_array()
            .and_then(|streams| streams.iter().find(|s| s["streamType"] == 2))
            .unwrap_or(&Value::Null);
        Ok(Some(Track {
            id,
            title: required(&item["title"])?.into(),
            artist: item["originalTitle"]
                .as_str()
                .or_else(|| item["grandparentTitle"].as_str())
                .unwrap_or_default()
                .into(),
            album: item["parentTitle"].as_str().unwrap_or_default().into(),
            cover_id: cover(item),
            number: positive(&item["index"]),
            year: positive(&item["year"]).or_else(|| positive(&item["parentYear"])),
            genre: names(&item["Genre"]),
            bit_depth: positive(&audio["bitDepth"]),
            bitrate_kbps: positive(&audio["bitrate"])
                .or_else(|| positive(&item["Media"][0]["bitrate"])),
            length: (item["duration"].as_u64()).and_then(|ms| u32::try_from(ms / 1000).ok()),
            gain: Gain {
                track: decibels(&audio["gain"]),
                track_peak: decibels(&audio["peak"]),
                album: decibels(&audio["albumGain"]),
                album_peak: decibels(&audio["albumPeak"]),
            },
            favorite: decibels(&item["userRating"]).is_some_and(|n| n >= 10.),
        }))
    }

    /// Only the entry of a single track includes its loudness.
    pub(super) fn details(&self, server: &Server, id: &str) -> Result<Option<Track>, String> {
        if !rating_key(id) {
            return Ok(None);
        }
        let request = server
            .client
            .get(server.url(&format!("library/metadata/{id}")));
        let data = self.data(server, request)?;
        let item = &data["MediaContainer"]["Metadata"][0];
        if item["type"] != "track" || item_id(&item["ratingKey"])? != id {
            return Err(INVALID.into());
        }
        self.track(item)
    }

    pub(super) fn mix(&self, server: &Server, mix: &Mix) -> Result<Vec<Track>, String> {
        if !numeric(&mix.library) || !(mix.genre.is_empty() || numeric(&mix.genre)) {
            return Err(INVALID.into());
        }
        let sort = match mix.order {
            MixOrder::Random => "random",
            MixOrder::Newest => "addedAt:desc",
            MixOrder::Frequent => "viewCount:desc",
            MixOrder::Recent => "lastViewedAt:desc",
        };
        let mut path = format!("library/sections/{}/all?type=10&sort={sort}", mix.library);
        if !mix.genre.is_empty() {
            path += &format!("&album.genre={}", mix.genre);
        }
        // Plex compares numbers with "more than" and "less than" only.
        if mix.from > 0 {
            path += &format!("&album.year>>={}", mix.from - 1);
        }
        if mix.to > 0 {
            path += &format!("&album.year<<={}", mix.to + 1);
        }
        if mix.favorites {
            path += "&userRating>>=9";
        }
        if matches!(mix.order, MixOrder::Frequent | MixOrder::Recent) {
            path += "&viewCount>>=0";
        }
        let request = (server.client.get(server.url(&path)))
            .header("X-Plex-Container-Start", "0")
            .header("X-Plex-Container-Size", mix.count.to_string());
        self.tracks(server, request)
    }

    /// One page of tracks.
    pub(super) fn pages(
        &self,
        server: &Server,
        request: RequestBuilder,
        cursor: &mut Cursor,
    ) -> Result<(Vec<Track>, bool), String> {
        let request = request
            .header("X-Plex-Container-Start", cursor.offset.to_string())
            .header("X-Plex-Container-Size", LIMIT.to_string());
        let data = self.data(server, request)?;
        let container = &data["MediaContainer"];
        let items = container["Metadata"].as_array().map_or(&[][..], |i| i);
        let mut tracks = Vec::new();
        for item in items {
            tracks.extend(self.track(item)?);
        }
        Ok((tracks, cursor.advance(items, &container["totalSize"])?))
    }

    fn tracks(&self, server: &Server, request: RequestBuilder) -> Result<Vec<Track>, String> {
        let data = self.data(server, request)?;
        let items = data["MediaContainer"]["Metadata"].as_array();
        let tracks = items.into_iter().flatten().map(|item| self.track(item));
        Ok(tracks
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect())
    }

    pub(super) fn relatives(&self, server: &Server, id: &str) -> Result<Vec<LibraryItem>, String> {
        if !numeric(id) {
            return Err(INVALID.into());
        }
        let url = server.url(&format!("library/metadata/{id}/similar?count=50"));
        let data = self.data(server, server.client.get(url))?;
        let items = data["MediaContainer"]["Metadata"].as_array();
        (items.into_iter().flatten())
            .filter(|item| item["type"] == "artist")
            .map(|item| {
                let id = item_id(&item["ratingKey"])?;
                Ok(LibraryItem {
                    id: Some(id).filter(|id| numeric(id)).ok_or(INVALID)?,
                    title: required(&item["title"])?.into(),
                    subtitle: String::new(),
                    cover_id: cover(item),
                    library_index: 0,
                })
            })
            .collect()
    }

    pub(super) fn top_songs(
        &self,
        server: &Server,
        section: &str,
        id: &str,
    ) -> Result<Vec<Track>, String> {
        if !numeric(section) || !numeric(id) {
            return Err(INVALID.into());
        }
        let best = |rest: &str| {
            let route = format!("library/sections/{section}/all?type=10&artist.id={id}&{rest}");
            let request = (server.client.get(server.url(&route)))
                .header("X-Plex-Container-Start", "0")
                .header("X-Plex-Container-Size", "50");
            self.tracks(server, request)
        };
        // How many people in the world listen, then how often the user did.
        let known = best("group=title&ratingCount>>=0&sort=ratingCount:desc")?;
        if known.is_empty() {
            best("sort=viewCount:desc")
        } else {
            Ok(known)
        }
    }

    /// Needs the sonic analysis of a Plex Pass server.
    pub(super) fn similar(&self, server: &Server, id: &str) -> Result<Vec<Track>, String> {
        if !rating_key(id) {
            return Ok(Vec::new());
        }
        let url = server.url(&format!("library/metadata/{id}/nearest?limit=50"));
        self.tracks(server, server.client.get(url))
    }

    /// Lyrics are a stream of the audio part.
    pub(super) fn lyrics(
        &self,
        server: &Server,
        id: &str,
    ) -> Result<Option<RequestBuilder>, String> {
        if !rating_key(id) {
            return Ok(None);
        }
        let request = (server.client).get(server.url(&format!("library/metadata/{id}")));
        let data = self.data(server, request)?;
        let part = audio_part(&data["MediaContainer"]["Metadata"][0]);
        let stream = part.and_then(|p| p["Stream"].as_array()).and_then(|all| {
            let mut all = all.iter().filter(|s| {
                s["streamType"] == 4 && matches!(s["format"].as_str(), Some("lrc" | "txt"))
            });
            all.next()
        });
        let key = stream
            .and_then(|s| s["key"].as_str())
            .filter(|key| (key.strip_prefix("/library/streams/")).is_some_and(numeric));
        Ok(key.map(|key| server.client.get(server.url(&key[1..]))))
    }

    pub(super) fn media(
        &self,
        server: &Server,
        key: &str,
        cover: bool,
    ) -> Result<RequestBuilder, String> {
        if !media_key(key, cover) {
            return Err(INVALID.into());
        }
        let mut request = server.client.get(server.url(key));
        if !cover {
            request = request.query(&[("download", "1")]);
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;
    use ring::signature::{ED25519, UnparsedPublicKey};

    const JSON: &str = "application/json";

    fn account(headers: HeaderMap) -> Account {
        let (device, _) = Device::generate(Server::new("http://127.0.0.1:9").unwrap()).unwrap();
        Account {
            machine: "example".into(),
            auth: Mutex::new(Auth::new(headers)),
            device: Arc::new(device),
            name: None,
            parts: Mutex::default(),
        }
    }

    #[test]
    fn short_pin_signed_poll_and_untrusted_resources() {
        let (base, worker) = mock(vec![
            (JSON, r#"{"code":"AB12","id":123,"expiresIn":300}"#),
            (JSON, r#"{"code":"AB12","id":123,"authToken":null}"#),
            (JSON, r#"{"code":"AB12","id":123,"authToken":"cloud-only"}"#),
            (
                JSON,
                r#"[{"product":"Plex Media Server","owned":true,"provides":"server","presence":true,"clientIdentifier":"one","connections":[{"uri":"https://other.invalid"}]}]"#,
            ),
        ]);
        let challenge = PlexChallenge::new(Server::new(&base).unwrap()).unwrap();
        assert_eq!(challenge.code, "AB12");
        assert!(challenge.poll().unwrap().is_none());
        assert!(challenge.poll().err().unwrap().contains("HTTPS"));
        let requests = worker.join().unwrap();
        let body: Value =
            serde_json::from_str(requests[0].split_once("\r\n\r\n").unwrap().1).unwrap();
        let jwt = requests[1]
            .split_once("deviceJWT=")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap();
        let (message, signature) = jwt.rsplit_once('.').unwrap();
        let key = BASE64.decode(body["jwk"]["x"].as_str().unwrap()).unwrap();
        UnparsedPublicKey::new(&ED25519, key)
            .verify(message.as_bytes(), &BASE64.decode(signature).unwrap())
            .unwrap();
        assert!(requests[3].starts_with("GET /media/resources?includeHttps=1 "));
        assert!(requests[3].contains("x-plex-token: cloud-only"));
    }

    #[test]
    fn restored_device_refreshes_with_nonce_without_another_pin() {
        let (base, worker) = mock(vec![
            (JSON, r#"{"code":"AB12","id":123,"expiresIn":300}"#),
            (JSON, r#"{"nonce":"once"}"#),
            (JSON, r#"{"auth_token":"renewed"}"#),
            (JSON, "[]"),
            (JSON, r#"{"nonce":"again"}"#),
            ("expired", ""),
        ]);
        let cloud = Server::new(&base).unwrap();
        let pin = PlexChallenge::new(cloud.clone()).unwrap();
        let public = pin.device.key.public_key().as_ref().to_vec();
        assert!(Device::load(cloud.clone(), &pin.credential()[..15]).is_err());
        assert!(Device::load(cloud.clone(), &pin.credential()[..20]).is_err());
        let device = Arc::new(Device::load(cloud, pin.credential()).unwrap());
        assert_eq!(device.client_id, pin.device.client_id);
        drop(pin);
        assert!(device.refresh().err().unwrap().contains("online"));
        assert!(
            device
                .refresh()
                .err()
                .unwrap()
                .contains("authorization expired")
        );
        let requests = worker.join().unwrap();
        assert!(requests[1].starts_with("GET /media/auth/nonce "));
        assert!(requests[2].starts_with("POST /media/auth/token "));
        let data: Value =
            serde_json::from_str(requests[2].split_once("\r\n\r\n").unwrap().1).unwrap();
        let (message, signature) = data["jwt"].as_str().unwrap().rsplit_once('.').unwrap();
        UnparsedPublicKey::new(&ED25519, public)
            .verify(message.as_bytes(), &BASE64.decode(signature).unwrap())
            .unwrap();
        let payload = BASE64.decode(message.split_once('.').unwrap().1).unwrap();
        let claims: Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(claims["nonce"], "once");
        assert_eq!(claims["iss"], device.client_id);
        assert!(requests[3].contains("x-plex-token: renewed"));
    }

    #[test]
    fn a_failed_renewal_is_not_repeated_for_every_request() {
        let (cloud, cloud_worker) = mock(vec![(JSON, r#"{"nonce":"once"}"#), ("expired", "")]);
        let (base, worker) = mock(vec![("expired", ""); 3]);
        let server = Server::new(&base).unwrap();
        let mut account = account(headers("example"));
        account.device = Arc::new(Device::generate(Server::new(&cloud).unwrap()).unwrap().0);
        let get = || account.request(&server, server.client.get(server.url("identity")));
        for _ in 0..2 {
            assert!(get().unwrap_err().contains("authorization expired"));
        }
        assert_eq!(cloud_worker.join().unwrap().len(), 2);
        // A renewal that returned the same token leaves the refusal to the caller.
        account.auth.lock().unwrap().renewed = Some((Instant::now(), None));
        assert_eq!(get().unwrap().status(), 401);
        assert_eq!(worker.join().unwrap().len(), 3);
    }

    #[test]
    fn a_refused_write_is_repeated_once_with_the_new_token() {
        let account = Arc::new(account(headers("example")));
        let renewing = Arc::clone(&account);
        let (base, worker) =
            crate::tests::mock_with(vec![("expired", ""), (JSON, "{}")], move |index| {
                if index == 0 {
                    renewing
                        .auth
                        .lock()
                        .unwrap()
                        .headers
                        .insert("X-Plex-Token", sensitive("renewed").unwrap());
                }
            });
        let server = Server::new(&base).unwrap();
        let request = server
            .client
            .post(server.url("playlists"))
            .query(&[("title", "Mix")]);
        assert_eq!(account.request(&server, request).unwrap().status(), 200);
        let requests = worker.join().unwrap();
        assert!(!requests[0].contains("x-plex-token"));
        assert!(requests[1].starts_with("POST /media/playlists?title=Mix "));
        assert!(requests[1].contains("x-plex-token: renewed"));
    }

    #[test]
    fn saved_tracks_follow_the_verified_machine_and_resolve_the_current_part() {
        let (base, worker) = mock(vec![
            (
                JSON,
                r#"{"MediaContainer":{"Metadata":[{"ratingKey":"7","type":"track","Media":[{"Part":[{"key":"/library/parts/93/55/file.flac"}]}]}]}}"#,
            ),
            ("audio/flac", "fLaC"),
            ("audio/flac", "fLaC"),
            ("bad-request", ""),
            (
                JSON,
                r#"{"MediaContainer":{"Metadata":[{"ratingKey":"7","type":"movie","Media":[{"Part":[{"key":"/library/parts/93/55/file.flac"}]}]}]}}"#,
            ),
        ]);
        let mut session = Session {
            server: Server::new("https://first.example").unwrap(),
            login: Arc::new(Login::Plex(account(headers("example")))),
        };
        let old_scope = "Plex-9e64d3fec85cd862a4d3a64d4ea4b22d8ad21ab000f008c52ec65fc013c9c853";
        assert!(
            session
                .saved_track(old_scope, "/library/parts/13/45/file.flac")
                .is_some()
        );
        let scope = session.cache_scope();
        session.server = Server::new(&base).unwrap();
        assert_eq!(session.cache_scope(), scope);
        assert!(session.saved_track(old_scope, "7").is_none());
        assert!(session.saved_track(&scope, "../7").is_none());
        let track = session.saved_track(&scope, "7").unwrap();
        assert_eq!(track.cover_id.as_deref(), Some("/library/metadata/7/thumb"));
        let stream = session.stream(&track.id, Transfer::default()).unwrap();
        assert_eq!(std::io::read_to_string(stream).unwrap(), "fLaC");
        assert!(session.stream(&track.id, Transfer::default()).is_ok());
        assert!(session.stream(&track.id, Transfer::default()).is_err());
        assert!(session.stream(&track.id, Transfer::default()).is_err());
        let requests = worker.join().unwrap();
        assert!(requests[0].starts_with("GET /media/library/metadata/7 "));
        assert!(requests[2].starts_with("GET /library/parts/93/55/file.flac?download=1 "));
        assert!(requests[4].starts_with("GET /media/library/metadata/7 "));
        assert!(requests[1].starts_with("GET /library/parts/93/55/file.flac?download=1 "));
    }

    #[test]
    fn only_owned_direct_tls_and_strict_media_paths() {
        let mut connection = json!({"protocol":"https","address":"10.0.2.123","port":32400,
            "uri":"https://10-0-2-123.93b10b279ff8456686414add109854cd.plex.direct:32400"});
        assert!(direct_url(&connection).is_some());
        connection["relay"] = json!(true);
        assert!(direct_url(&connection).is_none());
        connection["relay"] = json!(false);
        for address in [
            "https://other.invalid",
            "https://10-0-2-123.93b10b279ff8456686414add109854cd.plex.direct.invalid:32400",
            "http://10-0-2-123.93b10b279ff8456686414add109854cd.plex.direct:32400",
            "https://10-0-2-124.93b10b279ff8456686414add109854cd.plex.direct:32400",
        ] {
            connection["uri"] = json!(address);
            assert!(direct_url(&connection).is_none());
        }
        assert!(!media_key(
            "//other.invalid/library/parts/1/2/file.mp3",
            false
        ));
        assert!(!media_key("/library/parts/1/2/file.mp3?bad", false));
        assert!(!media_key("/library/metadata/1/../thumb", true));
    }

    #[test]
    fn server_playlist_writes_use_rating_keys_and_recheck_smart_playlists() {
        let list = r#"{"MediaContainer":{"Metadata":[{"ratingKey":"9","title":"Morning","smart":false,"playlistType":"audio","type":"playlist"}]}}"#;
        let smart = list.replace("false", "true");
        let (base, worker) = mock(vec![
            (JSON, list),
            (JSON, list),
            (JSON, list),
            (JSON, list),
            (JSON, &smart),
            ("expired", ""),
        ]);
        let mut headers = headers("example");
        headers.insert("X-Plex-Token", sensitive("pms-only").unwrap());
        let session = Session {
            server: Server::new(&base).unwrap(),
            login: Arc::new(Login::Plex(account(headers))),
        };
        let scope = session.cache_scope();
        let lists = session.server_playlists().unwrap();
        assert_eq!(lists[0].name, "Morning");
        session
            .save_to_server(&scope, "42", Some(&lists[0]), "")
            .unwrap();
        session.save_to_server(&scope, "42", None, "A & B").unwrap();
        assert!(
            session
                .save_to_server(&scope, "42", Some(&lists[0]), "")
                .is_err()
        );
        assert!(session.save_to_server(&scope, "42", None, "Test").is_err());
        let requests = worker.join().unwrap();
        assert!(requests[0].starts_with("GET /media/playlists?"));
        assert!(requests[1].starts_with("GET /media/playlists/9 "));
        assert!(requests[2].starts_with("PUT /media/playlists/9/items?"));
        assert!(requests[2].contains(
            "uri=server%3A%2F%2Fexample%2Fcom.plexapp.plugins.library%2Flibrary%2Fmetadata%2F42"
        ));
        assert!(requests[3].starts_with("POST /media/playlists?"));
        assert!(requests[3].contains("title=A+%26+B"));
        assert!(requests[4].starts_with("GET /media/playlists/9 "));
        assert!(requests[5].starts_with("POST /media/playlists?"));
        assert!(
            requests
                .iter()
                .all(|r| r.contains("x-plex-token: pms-only"))
        );
    }

    #[test]
    fn servers_with_the_same_section_id_keep_separate_names_and_tokens() {
        let sections = r#"{"MediaContainer":{"Directory":[{"key":"x","type":"artist"},{"key":4,"type":"artist","title":"Music"}]}}"#;
        let (one, first) = mock(vec![(JSON, sections)]);
        let (two, second) = mock(vec![(JSON, sections)]);
        let resource = |name, owned, presence| {
            json!({"product":"Plex Media Server", "provides":"server",
            "name":name, "clientIdentifier":name, "owned":owned, "presence":presence, "accessToken":name})
        };
        let resources = json!([
            resource("Shared", false, true),
            resource("Offline", true, false),
            resource("Home", true, true),
            resource("Unreachable", true, true),
            resource("Studio", true, true)
        ]);
        let sessions = sessions(
            &resources,
            &account(headers("example")).device,
            |resource| match resource["name"].as_str() {
                Some("Home") => Server::new(&one),
                Some("Studio") => Server::new(&two),
                Some("Unreachable") => Err("offline".into()),
                _ => panic!("unexpected resource"),
            },
        )
        .unwrap();
        assert_eq!(sessions.len(), 2);
        assert_ne!(sessions[0].cache_scope(), sessions[1].cache_scope());
        assert_eq!(sessions[0].libraries().unwrap()[0].name, "Home · Music");
        assert_eq!(sessions[1].libraries().unwrap()[0].name, "Studio · Music");
        assert!(first.join().unwrap()[0].contains("x-plex-token: Home"));
        assert!(second.join().unwrap()[0].contains("x-plex-token: Studio"));
    }

    #[test]
    fn section_and_children_use_paged_ids_and_album_order() {
        use LibraryView::{Albums, Artists, Tracks};
        let album = r#"{"MediaContainer":{"librarySectionID":1,"Metadata":[{"ratingKey":"2","type":"album","title":"Sky","parentTitle":"Aries","year":2024,"thumb":"/library/metadata/2/thumb/5"}]}}"#;
        let (base, worker) = mock(vec![
            (
                JSON,
                r#"{"MediaContainer":{"totalSize":2,"Metadata":[{"ratingKey":1,"type":"artist","title":"Aries"}]}}"#,
            ),
            (
                JSON,
                r#"{"MediaContainer":{"totalSize":2,"Metadata":[{"ratingKey":"4","type":"artist","title":"Vega"}]}}"#,
            ),
            (JSON, album),
            (JSON, album),
            (
                JSON,
                r#"{"MediaContainer":{"librarySectionID":"1","Metadata":[
                {"type":"track","title":"Z","index":1,"Media":[{"Part":[{"key":"/library/parts/3/45/file.flac"}]}]},
                {"type":"track","title":"A","index":2,"Media":[{"Part":[{"key":"/library/parts/4/45/file.flac"}]}]}]}}"#,
            ),
            (JSON, album),
        ]);
        let account = account(headers("example"));
        let server = Server::new(&base).unwrap();
        let mut cursor = Cursor::default();
        let (artists, _, more) = account
            .page(&server, "1", Artists, "", "Rós &", &mut cursor)
            .unwrap();
        assert!(more);
        assert_eq!(artists[0].id, "1");
        let (_, _, more) = account
            .page(&server, "1", Artists, "", "Rós &", &mut cursor)
            .unwrap();
        assert!(!more);
        let page = |section, view, parent| {
            account.page(
                &server,
                section,
                view,
                parent,
                if parent.is_empty() { "Sky" } else { "" },
                &mut Cursor::default(),
            )
        };
        assert!(page("1", Albums, "../2").is_err());
        for parent in ["", &artists[0].id] {
            let (albums, _, _) = page("1", Albums, parent).unwrap();
            assert_eq!(albums[0].id, "2");
            assert_eq!(albums[0].subtitle, "Aries · 2024");
            assert_eq!(
                albums[0].cover_id.as_deref(),
                Some("/library/metadata/2/thumb/5")
            );
        }
        let (_, tracks, _) = page("1", Tracks, "2").unwrap();
        assert_eq!([&tracks[0].title, &tracks[1].title], ["Z", "A"]);
        assert!(page("9", Albums, "1").is_err());
        let requests = worker.join().unwrap();
        assert!(requests[0].starts_with("GET /media/library/sections/1/all?type=8&"));
        for request in &requests[..2] {
            assert!(request.contains("&title=R%C3%B3s+%26 "));
            assert!(!request.contains("artist.title"));
        }
        assert!(requests[1].contains("x-plex-container-start: 1"));
        assert!(requests[2].starts_with("GET /media/library/sections/1/all?type=9&"));
        assert!(requests[2].contains("&title=Sky "));
        assert!(requests[3].starts_with("GET /media/library/metadata/1/children "));
        assert!(requests[4].starts_with("GET /media/library/metadata/2/children "));
    }

    #[test]
    fn paging_counts_missing_parts_and_stops_on_empty_results() {
        let rows: Vec<_> = (1..=200).map(|id| json!({"ratingKey":id})).collect();
        let data = json!({"MediaContainer":{"totalSize":201,"Metadata":rows}}).to_string();
        let (base, worker) = mock(vec![
            (JSON, &data),
            (
                JSON,
                r#"{"MediaContainer":{"totalSize":201,"Metadata":[{"ratingKey":201,"title":"Rare","Media":[{"Part":[{"key":"/library/parts/201/1/file.flac"}]}]}]}}"#,
            ),
            (JSON, r#"{"MediaContainer":{"size":0}}"#),
        ]);
        let session = Session {
            server: Server::new(&base).unwrap(),
            login: Arc::new(Login::Plex(account(headers("example")))),
        };
        let mut cursor = Cursor::default();
        assert!(session.browse("a", "", &mut cursor).is_err());
        let (first, more) = session.browse("3", "", &mut cursor).unwrap();
        assert!(more && first.is_empty());
        let (next, more) = session.browse("3", "", &mut cursor).unwrap();
        assert!(!more);
        assert_eq!(next[0].title, "Rare");
        let (hits, more) = session
            .browse("3", "missing", &mut Cursor::default())
            .unwrap();
        assert!(hits.is_empty() && !more);
        let requests = worker.join().unwrap();
        assert!(requests[0].contains("x-plex-container-start: 0"));
        assert!(requests[1].contains("x-plex-container-start: 200"));
        assert!(requests[1].contains("x-plex-container-size: 200"));
    }

    #[test]
    fn plays_hearts_lyrics_and_rules_use_the_rating_key() {
        const SONG: &str = r#"{"MediaContainer":{"Metadata":[{"ratingKey":"12","type":"track","title":"Test","userRating":10.0,
            "Media":[{"Part":[{"key":"/library/parts/5/1/file.flac","Stream":[
            {"streamType":2,"gain":"-7.5","peak":"0.9"},
            {"streamType":4,"format":"lrc","key":"/library/streams/77"}]}]}]}]}}"#;
        let (base, worker) = mock(vec![
            (JSON, ""),
            (JSON, ""),
            (JSON, ""),
            (JSON, SONG),
            (JSON, SONG),
            (JSON, SONG),
            ("text/plain", "[00:01.00]One\n[00:02.50]Two"),
            (JSON, SONG),
        ]);
        let session = Session {
            server: Server::new(&base).unwrap(),
            login: Arc::new(Login::Plex(account(headers("example")))),
        };
        session.report("12", Play::Paused, 1.5, 60.).unwrap();
        // The server counts the play by itself.
        session.report("12", Play::Heard(1), 30., 60.).unwrap();
        session.set_favorite("12", true).unwrap();
        session.set_favorite("12", false).unwrap();
        assert!(session.set_favorite("/library/parts/5/1/a", true).is_err());
        let track = session.details("12").unwrap().unwrap();
        assert_eq!((track.favorite, track.gain.track), (true, Some(-7.5)));
        assert!(session.similar("12").unwrap().is_empty());
        let lyrics = session.lyrics("12", "", "Test").unwrap().unwrap();
        assert_eq!(lyrics.lines.len(), 2);
        let mut mix = Mix {
            library: "4".into(),
            genre: "31".into(),
            from: 1990,
            to: 1999,
            favorites: true,
            order: MixOrder::Frequent,
            count: 25,
            ..Mix::default()
        };
        assert_eq!(session.mix(&mix).unwrap()[0].id, "12");
        mix.genre = "31&x".into();
        assert!(session.mix(&mix).is_err());
        let requests = worker.join().unwrap();
        assert!(requests[0].starts_with(
            "GET /media/:/timeline?ratingKey=12&key=%2Flibrary%2Fmetadata%2F12&state=paused&time=1500&duration=60000 "
        ));
        assert!(
            requests[1].starts_with("PUT /media/:/rate?") && requests[1].contains("rating=10 ")
        );
        assert!(requests[2].contains("rating=-1 "));
        assert!(requests[4].contains("/library/metadata/12/nearest?limit=50 "));
        assert!(requests[6].contains("/library/streams/77 "));
        let rules = requests[7].replace("%3E", ">").replace("%3C", "<");
        assert!(rules.contains(
            "/sections/4/all?type=10&sort=viewCount:desc&album.genre=31&album.year>>=1989&album.year<<=2000&userRating>>=9&viewCount>>=0 "
        ));
        assert!(rules.contains("x-plex-container-size: 25"));
    }

    #[test]
    fn genres_and_album_orders_have_their_own_requests() {
        use LibraryView::*;
        const ALBUM: &str = r#"{"MediaContainer":{"totalSize":900,"Metadata":[{"ratingKey":"2","type":"album","title":"Sky"}]}}"#;
        let (base, worker) = mock(vec![
            (
                JSON,
                r#"{"MediaContainer":{"size":1,"Directory":[{"key":"31","title":"Jazz"}]}}"#,
            ),
            (JSON, ALBUM),
            (JSON, ALBUM),
            (JSON, ALBUM),
        ]);
        let session = Session {
            server: Server::new(&base).unwrap(),
            login: Arc::new(Login::Plex(account(headers("example")))),
        };
        let genres = session.genres("4").unwrap();
        assert_eq!((&*genres[0].id, &*genres[0].title), ("31", "Jazz"));
        let page = |view, parent: &str| {
            let page = session.catalog("4", view, parent, "", &mut Cursor::default());
            page.unwrap().2
        };
        assert!(page(Genre, "31") && page(Newest, ""));
        assert!(!page(Random, ""), "a second page would repeat albums");
        let requests = worker.join().unwrap();
        assert!(requests[0].contains("/sections/4/genre?type=9 "));
        assert!(requests[1].contains("type=9&sort=titleSort&genre=31 "));
        assert!(requests[2].contains("sort=addedAt:desc "));
        assert!(requests[3].contains("sort=random "));
    }

    #[test]
    fn direct_audio_and_cover_with_resource_token() {
        let (base, worker) = mock(vec![
            (
                JSON,
                r#"{"MediaContainer":{"Directory":[{"key":"2","type":"movie"},{"key":"4","type":"artist","title":"Pop"},{"key":"7","type":"artist","title":"Jazz"}]}}"#,
            ),
            (
                JSON,
                r#"{"MediaContainer":{"Metadata":[{"ratingKey":"12","title":"Test","grandparentTitle":"Nord","thumb":"/library/metadata/7/thumb/2",
                    "index":4,"parentYear":2021,"Genre":[{"tag":"Pop"}],"Media":[{"bitrate":800,
                    "Part":[{"key":"/library/parts/5/123/file.flac","Stream":[{"streamType":2,"bitDepth":16}]}]}]}]}}"#,
            ),
            ("image/png", "cover"),
            ("audio/flac", "fLaC"),
        ]);
        let server = Server::new(&base).unwrap();
        let mut headers = headers("example");
        headers.insert("X-Plex-Token", sensitive("pms-only").unwrap());
        let session = Session {
            server,
            login: Arc::new(Login::Plex(account(headers))),
        };
        let libraries = session.libraries().unwrap();
        assert_eq!(libraries.len(), 2);
        assert_eq!(libraries[1].name, "Jazz");
        let (tracks, more) = session
            .browse(&libraries[1].id, "Süd & West", &mut Cursor::default())
            .unwrap();
        assert!(!more);
        assert_eq!(tracks[0].id, "12");
        assert_eq!(tracks[0].artist, "Nord");
        assert_eq!(tracks[0].number, Some(4));
        assert_eq!(tracks[0].year, Some(2021));
        assert_eq!(tracks[0].genre.as_deref(), Some("Pop"));
        assert_eq!(tracks[0].bit_depth, Some(16));
        assert_eq!(tracks[0].bitrate_kbps, Some(800));
        assert_eq!(
            session.cover(tracks[0].cover_id.as_ref().unwrap()).unwrap(),
            b"cover"
        );
        let stream = session.stream(&tracks[0].id, Transfer::default()).unwrap();
        assert_eq!(std::io::read_to_string(stream).unwrap(), "fLaC");
        let requests = worker.join().unwrap();
        assert!(requests[1].starts_with("GET /media/library/sections/7/all?type=10&"));
        assert!(requests[1].contains("push=1&title=S%C3%BCd+%26+West&or=1&artist.title=S%C3%BCd+%26+West&or=1&album.title=S%C3%BCd+%26+West&pop=1"));
        assert!(requests[3].starts_with("GET /library/parts/5/123/file.flac?download=1 "));
        assert!(
            requests
                .iter()
                .all(|r| r.contains("x-plex-token: pms-only"))
        );
    }
}
