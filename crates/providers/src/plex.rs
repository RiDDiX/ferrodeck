//! Plex PIN with a temporary device key. Only owned servers with direct TLS.
use super::*;
use crate::browser::{LibraryItem, LibraryView};
use crate::catalog::{Page, item_id};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use std::{
    net::Ipv4Addr,
    time::{SystemTime, UNIX_EPOCH},
};

pub struct PlexChallenge {
    pub code: String,
    cloud: Server,
    client_id: String,
    key: Ed25519KeyPair,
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
    PlexChallenge::new(Server::new("https://clients.plex.tv/api/v2/")?)
}

impl PlexChallenge {
    fn new(cloud: Server) -> Result<Self, String> {
        let client_id = Uuid::new_v4().simple().to_string();
        let seed = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| "Device key missing.")?;
        let key = Ed25519KeyPair::from_pkcs8(seed.as_ref()).map_err(|_| "Invalid device key.")?;
        let pin = json(
            cloud
                .client
                .post(cloud.url("pins"))
                .headers(headers(&client_id))
                .header("Accept", "application/json")
                .json(&json!({"strong":false,"jwk":{
                    "kty":"OKP", "crv":"Ed25519", "alg":"EdDSA", "kid":client_id,
                    "x": BASE64.encode(key.public_key().as_ref())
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
            key,
            cloud,
            client_id,
            expires: Instant::now() + Duration::from_secs(seconds),
        })
    }

    fn device_jwt(&self) -> Result<String, String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Check the system clock.")?
            .as_secs();
        let header = json!({"kid":self.client_id,"alg":"EdDSA","typ":"JWT"});
        let claims = json!({"aud":"plex.tv","iss":self.client_id,"iat":now,"exp":now+60});
        let message = format!(
            "{}.{}",
            BASE64.encode(header.to_string()),
            BASE64.encode(claims.to_string())
        );
        let signature = self.key.sign(message.as_bytes());
        Ok(format!("{message}.{}", BASE64.encode(signature.as_ref())))
    }

    pub fn poll(&self) -> Result<Option<Vec<Session>>, String> {
        if Instant::now() >= self.expires {
            return Err("Plex PIN expired.".into());
        }
        let state = json(
            self.cloud
                .client
                .get(self.cloud.url(&format!("pins/{}", self.id)))
                .headers(headers(&self.client_id))
                .header("Accept", "application/json")
                .query(&[("deviceJWT", self.device_jwt()?)]),
        )?;
        if state["id"] != self.id || state["code"] != self.code {
            return Err(INVALID.into());
        }
        if state["authToken"].is_null() {
            return Ok(None);
        }
        let token = required(&state["authToken"])?;
        let resources = json(
            self.cloud
                .client
                .get(self.cloud.url("resources?includeHttps=1"))
                .headers(headers(&self.client_id))
                .header("Accept", "application/json")
                .header("X-Plex-Token", sensitive(token)?),
        )?;
        sessions(&resources, &self.client_id, |r| {
            verify_server(r, &self.cloud.client)
        })
        .map(Some)
    }
}

fn sessions(
    resources: &Value,
    client_id: &str,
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
            let mut headers = headers(client_id);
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
                login: Arc::new(Login::Plex(Account { headers, name })),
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

pub(super) struct Account {
    headers: HeaderMap,
    name: Option<String>,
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

impl Account {
    pub(super) fn libraries(&self, server: &Server) -> Result<Vec<Library>, String> {
        let data = json(
            server
                .client
                .get(server.url("library/sections"))
                .headers(self.headers.clone())
                .header("Accept", "application/json"),
        )?;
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
            LibraryView::Albums => ("album", 9),
            LibraryView::Tracks => ("track", 10),
        };
        let path = if parent.is_empty() {
            format!("library/sections/{section}/all?type={number}&sort=title")
        } else if numeric(parent) && view != LibraryView::Artists {
            // PMS orders album children by disc and track, including across pages.
            format!("library/metadata/{parent}/children")
        } else {
            return Err(INVALID.into());
        };
        let mut request = server
            .client
            .get(server.url(&path))
            .headers(self.headers.clone())
            .header("Accept", "application/json")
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
        let data = json(request)?;
        let container = &data["MediaContainer"];
        if !container["librarySectionID"].is_null()
            && item_id(&container["librarySectionID"])? != section
        {
            return Err(INVALID.into());
        }
        if container["size"] == 0 && container["Metadata"].is_null() {
            return Ok((Vec::new(), Vec::new(), false));
        }
        let items = container["Metadata"].as_array().ok_or(INVALID)?;
        let mut groups = Vec::new();
        let mut tracks = Vec::new();
        for item in items {
            if item["type"].as_str().is_some_and(|t| t != kind) {
                continue;
            }
            let cover_id = [&item["thumb"], &item["parentThumb"]]
                .into_iter()
                .filter_map(Value::as_str)
                .find(|key| media_key(key, true))
                .map(str::to_owned);
            if view != LibraryView::Tracks {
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
                    cover_id,
                });
                continue;
            }
            let Some([part]) = item["Media"][0]["Part"].as_array().map(Vec::as_slice) else {
                continue;
            };
            let Some(id) = part["key"].as_str().filter(|s| media_key(s, false)) else {
                continue;
            };
            let audio = part["Stream"]
                .as_array()
                .and_then(|streams| streams.iter().find(|s| s["streamType"] == 2))
                .unwrap_or(&Value::Null);
            tracks.push(Track {
                id: id.into(),
                title: required(&item["title"])?.into(),
                artist: item["originalTitle"]
                    .as_str()
                    .or_else(|| item["grandparentTitle"].as_str())
                    .unwrap_or_default()
                    .into(),
                album: item["parentTitle"].as_str().unwrap_or_default().into(),
                cover_id,
                number: positive(&item["index"]),
                year: positive(&item["year"]).or_else(|| positive(&item["parentYear"])),
                genre: names(&item["Genre"]),
                bit_depth: positive(&audio["bitDepth"]),
                bitrate_kbps: positive(&audio["bitrate"])
                    .or_else(|| positive(&item["Media"][0]["bitrate"])),
            });
        }
        Ok((
            groups,
            tracks,
            cursor.advance(items, &container["totalSize"])?,
        ))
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
        let mut request = server
            .client
            .get(server.url(key))
            .headers(self.headers.clone());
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
    fn servers_with_the_same_section_id_keep_separate_names_and_tokens() {
        let sections = r#"{"MediaContainer":{"Directory":[{"key":"x","type":"artist"},{"key":4,"type":"artist","title":"Music"}]}}"#;
        let (one, first) = mock(vec![(JSON, sections)]);
        let (two, second) = mock(vec![(JSON, sections)]);
        let resource = |name, owned, presence| {
            json!({"product":"Plex Media Server", "provides":"server",
            "name":name, "owned":owned, "presence":presence, "accessToken":name})
        };
        let resources = json!([
            resource("Shared", false, true),
            resource("Offline", true, false),
            resource("Home", true, true),
            resource("Unreachable", true, true),
            resource("Studio", true, true)
        ]);
        let sessions = sessions(&resources, "example", |resource| {
            match resource["name"].as_str() {
                Some("Home") => Server::new(&one),
                Some("Studio") => Server::new(&two),
                Some("Unreachable") => Err("offline".into()),
                _ => panic!("unexpected resource"),
            }
        })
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
        let account = Account {
            headers: headers("example"),
            name: None,
        };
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
            login: Arc::new(Login::Plex(Account {
                headers: headers("example"),
                name: None,
            })),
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
    fn direct_audio_and_cover_with_resource_token() {
        let (base, worker) = mock(vec![
            (
                JSON,
                r#"{"MediaContainer":{"Directory":[{"key":"2","type":"movie"},{"key":"4","type":"artist","title":"Pop"},{"key":"7","type":"artist","title":"Jazz"}]}}"#,
            ),
            (
                JSON,
                r#"{"MediaContainer":{"Metadata":[{"title":"Test","grandparentTitle":"Nord","thumb":"/library/metadata/7/thumb/2",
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
            login: Arc::new(Login::Plex(Account {
                headers,
                name: None,
            })),
        };
        let libraries = session.libraries().unwrap();
        assert_eq!(libraries.len(), 2);
        assert_eq!(libraries[1].name, "Jazz");
        let (tracks, more) = session
            .browse(&libraries[1].id, "Süd & West", &mut Cursor::default())
            .unwrap();
        assert!(!more);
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
