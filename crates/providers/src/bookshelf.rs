//! Audiobookshelf 2.26 and later. Desktop downloads only authorized single files.
use super::*;
use std::sync::{Mutex, OnceLock};

struct Tokens {
    auth: HeaderValue,
    refresh: HeaderValue,
}

impl Tokens {
    fn from_response(response: &Value) -> Result<Self, String> {
        let user = &response["user"];
        let access = required(&user["accessToken"])?;
        Ok(Self {
            auth: sensitive(&format!("Bearer {access}"))?,
            refresh: sensitive(required(&user["refreshToken"])?)?,
        })
    }
}

type Renewed = Box<dyn Fn(Credential) + Send + Sync>;

pub(super) struct Account {
    tokens: Mutex<Tokens>,
    pub(super) user: String,
    pub(super) renewed: OnceLock<Renewed>,
}

pub fn audiobookshelf(server: &str, username: &str, password: &str) -> Result<Session, String> {
    if username.trim().is_empty() {
        return Err("Username required.".into());
    }
    let server = Server::new(server)?;
    let result = json(
        server
            .client
            .post(server.url("login"))
            .header("x-return-tokens", "true")
            .json(&json!({"username": username, "password": password})),
    )?;
    let account = Account {
        tokens: Mutex::new(Tokens::from_response(&result)?),
        user: username.into(),
        renewed: OnceLock::new(),
    };
    Ok(Session {
        server,
        login: Arc::new(Login::Audiobookshelf(account)),
    })
}

impl Account {
    pub(super) fn restore(user: String, auth: &str, refresh: &str) -> Result<Self, String> {
        Ok(Self {
            tokens: Mutex::new(Tokens {
                auth: sensitive(auth)?,
                refresh: sensitive(refresh)?,
            }),
            user,
            renewed: OnceLock::new(),
        })
    }

    pub(super) fn credential(&self, server: &Server) -> Result<Credential, String> {
        self.encode(server, &*self.tokens.lock().map_err(|_| INVALID)?)
    }

    fn encode(&self, server: &Server, tokens: &Tokens) -> Result<Credential, String> {
        let text = |value: &HeaderValue| value.to_str().map(str::to_owned).map_err(|_| INVALID);
        let secrets = [text(&tokens.auth)?, text(&tokens.refresh)?].map(zeroize::Zeroizing::new);
        let [auth, refresh] = &secrets;
        Ok(saved::encode(
            server,
            "Audiobookshelf",
            &self.user,
            [auth, refresh],
        ))
    }

    pub(super) fn request(
        &self,
        server: &Server,
        request: RequestBuilder,
    ) -> Result<Response, String> {
        let auth = self.tokens.lock().map_err(|_| INVALID)?.auth.clone();
        let first = request.try_clone().ok_or(INVALID)?;
        let response = perform(first.header(AUTHORIZATION, &auth))?;
        if response.status() != 401 {
            return Ok(response);
        }
        // Refresh only the expired token even during concurrent artwork requests.
        let mut tokens = self.tokens.lock().map_err(|_| INVALID)?;
        if tokens.auth == auth {
            let result = json(
                server
                    .client
                    .post(server.url("auth/refresh"))
                    .header("x-refresh-token", &tokens.refresh),
            )?;
            *tokens = Tokens::from_response(&result)?;
            // The server has already revoked the previous refresh token.
            if let Some(save) = self.renewed.get() {
                let _ = self.encode(server, &tokens).map(save);
            }
        }
        let retry = request.header(AUTHORIZATION, &tokens.auth);
        drop(tokens);
        perform(retry)
    }

    pub(super) fn get(&self, server: &Server, request: RequestBuilder) -> Result<Response, String> {
        checked(self.request(server, request)?)
    }

    fn data(&self, server: &Server, route: &str) -> Result<Value, String> {
        let response = self.get(server, server.client.get(server.url(route)))?;
        serde_json::from_slice(&bytes(response)?).map_err(|_| INVALID.into())
    }

    pub(super) fn libraries(&self, server: &Server) -> Result<Vec<Library>, String> {
        let data = self.data(server, "api/libraries")?;
        let libraries = data["libraries"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .filter(|library| library["mediaType"] == "book")
            .map(|library| Library::new(&library["id"], &library["name"], false))
            .collect::<Result<Vec<_>, _>>()?;
        if libraries.is_empty() {
            return Err("No audiobook library available.".into());
        }
        Ok(libraries)
    }

    pub(super) fn browse(
        &self,
        server: &Server,
        id: &str,
        query: &str,
        cursor: &mut Cursor,
    ) -> Result<(Vec<Track>, bool), String> {
        // The search endpoint has no offset. Filter paged items so no match is lost.
        let result = self.data(
            server,
            &format!(
                "api/libraries/{id}/items?minified=1&limit={LIMIT}&page={}",
                cursor.page
            ),
        )?;
        let items = result["results"].as_array().ok_or(INVALID)?;
        let mut tracks = items
            .iter()
            .filter(|item| {
                item["media"]["numAudioFiles"] == 1
                    && item["media"]["numTracks"] != 0
                    && item["isMissing"] != true
                    && item["isInvalid"] != true
            })
            .map(|item| {
                let id = path_id(required(&item["id"])?)?;
                let meta = &item["media"]["metadata"];
                Ok(Track {
                    id: id.into(),
                    title: required(&meta["title"])?.into(),
                    artist: meta["authorName"].as_str().unwrap_or_default().into(),
                    album: meta["seriesName"].as_str().unwrap_or_default().into(),
                    cover_id: item["media"]["coverPath"].as_str().map(|_| id.into()),
                    year: positive(&meta["publishedYear"]),
                    genre: names(&meta["genres"]),
                    ..Track::default()
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        if !query.is_empty() {
            let query = query.to_lowercase();
            tracks.retain(|t| {
                [&t.title, &t.artist, &t.album]
                    .iter()
                    .any(|field| field.to_lowercase().contains(&query))
            });
        }
        Ok((tracks, cursor.advance(items, &result["total"])?))
    }

    pub(super) fn media(
        &self,
        server: &Server,
        id: &str,
        cover: bool,
    ) -> Result<RequestBuilder, String> {
        let item = format!("api/items/{}", path_id(id)?);
        let path = if cover {
            format!("{item}/cover?width=512&format=jpeg")
        } else {
            let data = self.data(server, &item)?;
            let [file] = data["media"]["audioFiles"]
                .as_array()
                .ok_or(INVALID)?
                .as_slice()
            else {
                return Err("Only single-file audiobooks are supported.".into());
            };
            let ino = path_id(required(&file["ino"])?)?;
            format!("{item}/file/{ino}/download")
        };
        Ok(server.client.get(server.url(&path)))
    }

    pub(super) fn logout(&self, server: &Server) -> Result<(), String> {
        let tokens = self.tokens.lock().map_err(|_| INVALID)?;
        send(
            server
                .client
                .post(server.url("logout"))
                .header(AUTHORIZATION, &tokens.auth)
                .header("x-refresh-token", &tokens.refresh),
        )?;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Chapter {
    pub start: f64,
    pub title: String,
}

#[derive(Clone, Debug, Default)]
pub struct Book {
    pub resume: f64,
    pub chapters: Vec<Chapter>,
}

impl Session {
    pub fn book(&self, id: &str) -> Result<Option<Book>, String> {
        let Login::Audiobookshelf(account) = &*self.login else {
            return Ok(None);
        };
        let item = account.data(
            &self.server,
            &format!("api/items/{}?expanded=1&include=progress", path_id(id)?),
        )?;
        let progress = &item["userMediaProgress"];
        let duration = item["media"]["duration"].as_f64().unwrap_or(f64::INFINITY);
        let resume = progress["currentTime"]
            .as_f64()
            .filter(|&t| t >= 0. && t < duration && progress["isFinished"] != true)
            .unwrap_or_default();
        let mut chapters: Vec<_> = item["media"]["chapters"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let start = c["start"].as_f64()?;
                (start >= 0. && start < duration).then_some(Chapter {
                    start,
                    title: required(&c["title"]).ok()?.to_owned(),
                })
            })
            .collect();
        chapters.sort_by(|a, b| a.start.total_cmp(&b.start));
        Ok(Some(Book { resume, chapters }))
    }

    pub fn progress(&self, id: &str, seconds: f64, duration: f64) -> Result<(), String> {
        let Login::Audiobookshelf(account) = &*self.login else {
            return Ok(());
        };
        if !duration.is_finite() || duration <= 0. || !(0.0..=duration).contains(&seconds) {
            return Err("Invalid listening position.".into());
        }
        let url = self
            .server
            .url(&format!("api/me/progress/{}", path_id(id)?));
        account.get(
            &self.server,
            self.server.client.patch(url).json(&json!({
                "currentTime": seconds, "duration":duration, "progress":seconds/duration,
                "isFinished":seconds == duration,
            })),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reading_progress_and_chapters_are_in_seconds() {
        let (url, server) = crate::tests::mock(vec![
            (
                "application/json",
                r#"{"user":{"accessToken":"one","refreshToken":"two"}}"#,
            ),
            (
                "application/json",
                r#"{"userMediaProgress":{"currentTime":40.5},"media":{"duration":60,"chapters":[{"start":30,"title":"End"},{"start":-1,"title":"Invalid"},{"start":0,"title":"Beginning"}]}}"#,
            ),
            ("application/json", "{}"),
            (
                "application/json",
                r#"{"userMediaProgress":{"currentTime":59,"isFinished":true}}"#,
            ),
        ]);
        let session = audiobookshelf(&url, "reader", "test").unwrap();
        let book = session.book("abc").unwrap().unwrap();
        assert_eq!(book.resume, 40.5);
        assert_eq!(book.chapters.len(), 2);
        assert_eq!(book.chapters[0].title, "Beginning");
        assert!(session.progress("abc", f64::NAN, 60.).is_err());
        assert!(session.progress("../x", 45., 60.).is_err());
        session.progress("abc", 45., 60.).unwrap();
        assert_eq!(session.book("abc").unwrap().unwrap().resume, 0.);
        let requests = server.join().unwrap();
        assert!(requests[1].starts_with("GET /media/api/items/abc?expanded=1&include=progress "));
        assert!(requests[2].starts_with("PATCH /media/api/me/progress/abc "));
        assert!(requests[2].contains(r#""progress":0.75"#));
    }
}
