//! Plays for ListenBrainz and Last.fm, whatever the source of the track.
use super::{INVALID, Server, perform};
use crate::{Cursor, Session, Track};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

const LISTENBRAINZ: &str = "https://api.listenbrainz.org";
const LAST_FM: &str = "https://ws.audioscrobbler.com/2.0";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tune {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// In seconds, or zero.
    pub length: u32,
    /// In seconds since 1970.
    pub started: u64,
}

#[derive(Serialize, Deserialize)]
enum Secret {
    ListenBrainz {
        server: String,
        token: String,
    },
    LastFm {
        key: String,
        secret: String,
        session: String,
    },
}

pub struct Scrobbler {
    server: Server,
    secret: Secret,
    pub user: String,
}

/// Why a play did not arrive.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// Worth another attempt.
    Later,
    Never,
}

/// Waits for the user to allow the access in the browser.
pub struct LastFmLogin {
    server: Server,
    key: String,
    secret: String,
    token: String,
    pub url: String,
}

/// A list that ListenBrainz made for the user.
#[derive(Clone, Debug, PartialEq)]
pub struct MadeFor {
    pub name: String,
    id: String,
}

/// Every parameter in order, then the secret. `format` stays out.
fn signed(args: &[(&str, &str)], secret: &str) -> Vec<(String, String)> {
    let mut args: Vec<(String, String)> = (args.iter())
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    args.sort();
    let mut hash = Md5::new();
    for (key, value) in &args {
        hash.update(key);
        hash.update(value);
    }
    hash.update(secret);
    let hash: String = (hash.finalize().iter())
        .map(|b| format!("{b:02x}"))
        .collect();
    args.push(("api_sig".into(), hash));
    args.push(("format".into(), "json".into()));
    args
}

fn last_fm(server: &Server, args: &[(&str, &str)], secret: &str) -> Result<Value, String> {
    // Errors come with a status of their own, and the body tells more.
    let response = perform(
        server
            .client
            .post(server.url(""))
            .form(&signed(args, secret)),
    )?;
    serde_json::from_slice(&super::bytes(response)?).map_err(|_| INVALID.into())
}

fn plain(text: &str) -> Result<String, String> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= 256 && text.chars().all(|c| c.is_ascii_graphic()))
        .then(|| text.to_owned())
        .ok_or_else(|| "Access denied. Check your sign-in details and permissions.".into())
}

pub fn begin_last_fm(key: &str, secret: &str) -> Result<LastFmLogin, String> {
    login_at(Server::new(LAST_FM)?, key, secret)
}

fn login_at(server: Server, key: &str, secret: &str) -> Result<LastFmLogin, String> {
    let (key, secret) = (plain(key)?, plain(secret)?);
    let data = last_fm(
        &server,
        &[("method", "auth.getToken"), ("api_key", &key)],
        &secret,
    )?;
    let token = data["token"]
        .as_str()
        .filter(|t| {
            t.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
        })
        .ok_or("Access denied. Check your sign-in details and permissions.")?;
    let key_text = percent_encoding::utf8_percent_encode(&key, percent_encoding::NON_ALPHANUMERIC);
    Ok(LastFmLogin {
        url: format!("https://www.last.fm/api/auth/?api_key={key_text}&token={token}"),
        token: token.into(),
        server,
        key,
        secret,
    })
}

impl LastFmLogin {
    pub fn finish(&self) -> Result<Scrobbler, String> {
        let args = [
            ("method", "auth.getSession"),
            ("api_key", &*self.key),
            ("token", &*self.token),
        ];
        let data = last_fm(&self.server, &args, &self.secret)?;
        let session = &data["session"];
        let (Some(user), Some(token)) = (session["name"].as_str(), session["key"].as_str()) else {
            return Err("Allow the access in the browser first.".into());
        };
        Ok(Scrobbler {
            server: self.server.clone(),
            secret: Secret::LastFm {
                key: self.key.clone(),
                secret: self.secret.clone(),
                session: token.into(),
            },
            user: user.into(),
        })
    }
}

impl Scrobbler {
    /// An empty address means listenbrainz.org.
    pub fn listenbrainz(address: &str, token: &str) -> Result<Self, String> {
        let address = Some(address.trim())
            .filter(|a| !a.is_empty())
            .unwrap_or(LISTENBRAINZ);
        let (server, token) = (Server::new(address)?, plain(token)?);
        let request = (server.client.get(server.url("1/validate-token")))
            .header("Authorization", format!("Token {token}"));
        let data = super::json(request)?;
        let user = data["user_name"]
            .as_str()
            .filter(|_| data["valid"] != false);
        Ok(Self {
            user: (user.ok_or("Access denied. Check your sign-in details and permissions.")?)
                .into(),
            secret: Secret::ListenBrainz {
                server: address.into(),
                token,
            },
            server,
        })
    }

    pub fn service(&self) -> &'static str {
        match self.secret {
            Secret::ListenBrainz { .. } => "ListenBrainz",
            Secret::LastFm { .. } => "Last.fm",
        }
    }

    /// For the credential store.
    pub fn save(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(serde_json::to_vec(&(&self.user, &self.secret)).unwrap_or_default())
    }

    pub fn restore(data: &[u8]) -> Result<Self, String> {
        let (user, secret): (String, Secret) = serde_json::from_slice(data).map_err(|_| INVALID)?;
        let server = match &secret {
            Secret::ListenBrainz { server, .. } => server,
            Secret::LastFm { .. } => LAST_FM,
        };
        Ok(Self {
            server: Server::new(server)?,
            secret,
            user,
        })
    }

    /// Tell what plays right now, or what the user has heard.
    pub fn send(&self, tune: &Tune, heard: bool) -> Result<(), Refused> {
        if tune.title.is_empty() || tune.artist.is_empty() {
            return Err(Refused::Never);
        }
        match &self.secret {
            Secret::ListenBrainz { token, .. } => {
                let mut info =
                    json!({"media_player": "FerroDeck", "submission_client": "FerroDeck"});
                if tune.length > 0 {
                    info["duration"] = tune.length.into();
                }
                let mut track = json!({
                    "artist_name": tune.artist, "track_name": tune.title, "additional_info": info,
                });
                if !tune.album.is_empty() {
                    track["release_name"] = (&*tune.album).into();
                }
                let mut listen = json!({"track_metadata": track});
                if heard {
                    listen["listened_at"] = tune.started.into();
                }
                let kind = if heard { "single" } else { "playing_now" };
                let request = (self.server.client.post(self.server.url("1/submit-listens")))
                    .header("Authorization", format!("Token {token}"))
                    .json(&json!({"listen_type": kind, "payload": [listen]}));
                match perform(request).map(|r| r.status().as_u16()) {
                    Ok(200) => Ok(()),
                    // The token may be valid again after a new sign-in.
                    Ok(401 | 429 | 500..) | Err(_) => Err(Refused::Later),
                    Ok(_) => Err(Refused::Never),
                }
            }
            Secret::LastFm {
                key,
                secret,
                session,
            } => {
                // Last.fm wants nothing shorter.
                if heard && tune.length <= 30 {
                    return Err(Refused::Never);
                }
                let (length, started) = (tune.length.to_string(), tune.started.to_string());
                let mut args = vec![
                    ("api_key", &**key),
                    ("sk", session),
                    ("artist", &tune.artist),
                    ("track", &tune.title),
                ];
                if !tune.album.is_empty() {
                    args.push(("album", &tune.album));
                }
                if tune.length > 0 {
                    args.push(("duration", &length));
                }
                if heard {
                    args.extend([("method", "track.scrobble"), ("timestamp", &*started)]);
                } else {
                    args.push(("method", "track.updateNowPlaying"));
                }
                let answer = last_fm(&self.server, &args, secret).map_err(|_| Refused::Later)?;
                match answer["error"].as_u64() {
                    None => Ok(()),
                    // Expired session, offline, busy or too many requests.
                    Some(8 | 9 | 11 | 16 | 29) => Err(Refused::Later),
                    Some(_) => Err(Refused::Never),
                }
            }
        }
    }

    /// Lists such as "Weekly Exploration". Last.fm has none.
    pub fn made_for(&self) -> Result<Vec<MadeFor>, String> {
        if !matches!(self.secret, Secret::ListenBrainz { .. }) {
            return Ok(Vec::new());
        }
        let user =
            percent_encoding::utf8_percent_encode(&self.user, percent_encoding::NON_ALPHANUMERIC);
        let url = (self.server).url(&format!("1/user/{user}/playlists/createdfor"));
        let data = super::json(self.server.client.get(url))?;
        let lists = data["playlists"].as_array().ok_or(INVALID)?;
        Ok((lists.iter())
            .filter_map(|list| {
                let list = &list["playlist"];
                let id = list["identifier"]
                    .as_str()?
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()?;
                Some(MadeFor {
                    name: list["title"].as_str()?.into(),
                    id: uuid::Uuid::parse_str(id).ok()?.to_string(),
                })
            })
            .collect())
    }

    pub fn tunes(&self, list: &MadeFor) -> Result<Vec<Tune>, String> {
        let url = self.server.url(&format!("1/playlist/{}", list.id));
        let data = super::json(self.server.client.get(url))?;
        let tracks = data["playlist"]["track"].as_array().ok_or(INVALID)?;
        Ok((tracks.iter())
            .filter_map(|track| {
                Some(Tune {
                    title: track["title"].as_str()?.into(),
                    artist: track["creator"].as_str()?.into(),
                    ..Tune::default()
                })
            })
            .collect())
    }
}

/// The title without a remark such as "(2011 Remaster)".
fn plain_title(text: &str) -> &str {
    let end = text.find(['(', '[']).filter(|i| *i > 0);
    text[..end.unwrap_or(text.len())].trim()
}

fn letters(text: &str) -> String {
    let text = plain_title(text).to_lowercase();
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

impl Session {
    /// The same song in this library.
    pub fn find_tune(&self, library: &str, tune: &Tune) -> Result<Option<Track>, String> {
        let (title, artist) = (letters(&tune.title), letters(&tune.artist));
        let query = plain_title(&tune.title);
        let (tracks, _) = self.browse(library, query, &mut Cursor::default())?;
        Ok(tracks.into_iter().find(|t| {
            let other = letters(&t.artist);
            letters(&t.title) == title
                && !other.is_empty()
                && !artist.is_empty()
                && (other.contains(&artist) || artist.contains(&other))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;

    const JSON: &str = "application/json";

    fn tune() -> Tune {
        Tune {
            title: "Blue".into(),
            artist: "Ann".into(),
            album: "Sea".into(),
            length: 200,
            started: 1700,
        }
    }

    #[test]
    fn listenbrainz_learns_of_a_play_and_offers_lists() {
        let (base, worker) = mock(vec![
            (JSON, r#"{"valid":true,"user_name":"an n"}"#),
            (JSON, r#"{"status":"ok"}"#),
            (JSON, r#"{"status":"ok"}"#),
            (
                JSON,
                r#"{"playlists":[{"playlist":{"title":"Weekly",
                "identifier":"https://listenbrainz.org/playlist/1ddb30e0-6c2a-4b4c-9c0c-d3a6bd3e2f10"}},
                {"playlist":{"title":"Odd","identifier":"https://listenbrainz.org/../x"}}]}"#,
            ),
            (
                JSON,
                r#"{"playlist":{"track":[{"title":"Blue","creator":"Ann"}]}}"#,
            ),
        ]);
        assert!(Scrobbler::listenbrainz(&base, "a b").is_err());
        let brainz = Scrobbler::listenbrainz(&base, " secret ").unwrap();
        let brainz = Scrobbler::restore(&brainz.save()).unwrap();
        assert_eq!((brainz.service(), &*brainz.user), ("ListenBrainz", "an n"));
        brainz.send(&tune(), false).unwrap();
        brainz.send(&tune(), true).unwrap();
        let lists = brainz.made_for().unwrap();
        assert_eq!(lists.len(), 1);
        assert_eq!(brainz.tunes(&lists[0]).unwrap()[0].artist, "Ann");
        let requests = worker.join().unwrap();
        assert!(
            requests[0]
                .to_lowercase()
                .contains("authorization: token secret")
        );
        assert!(requests[1].contains("playing_now") && !requests[1].contains("listened_at"));
        assert!(requests[2].contains(r#""listened_at":1700"#));
        assert!(requests[3].contains("/1/user/an%20n/playlists/createdfor "));
    }

    #[test]
    fn last_fm_gets_signed_plays() {
        // The example order of the documentation: names and values, then the secret.
        let args = signed(&[("b", "2"), ("a", "1")], "s");
        let hash = Md5::digest(b"a1b2s");
        let hash: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert!(args.contains(&("api_sig".into(), hash)));
        let (base, worker) = mock(vec![
            (JSON, r#"{"token":"tok-1"}"#),
            (JSON, r#"{"error":14,"message":"not authorized"}"#),
            (JSON, r#"{"session":{"name":"ann","key":"sess"}}"#),
            (JSON, r#"{"scrobbles":{}}"#),
            (JSON, r#"{"error":16}"#),
            (JSON, r#"{"error":6}"#),
        ]);
        let login = login_at(Server::new(&base).unwrap(), "key", "hush").unwrap();
        assert!(login.url.ends_with("api_key=key&token=tok-1"));
        assert!(login.finish().is_err());
        let fm = login.finish().unwrap();
        assert_eq!((fm.service(), &*fm.user), ("Last.fm", "ann"));
        fm.send(&tune(), true).unwrap();
        assert_eq!(fm.send(&tune(), true), Err(Refused::Later));
        assert_eq!(fm.send(&tune(), true), Err(Refused::Never));
        let short = Tune {
            length: 20,
            ..tune()
        };
        assert_eq!(fm.send(&short, true), Err(Refused::Never));
        let requests = worker.join().unwrap();
        assert!(requests[3].contains("timestamp=1700") && requests[3].contains("api_sig="));
        assert!(requests.iter().all(|r| !r.contains("hush")));
    }

    #[test]
    fn songs_match_despite_their_spelling() {
        assert_eq!(letters("Don't Stop (Live)"), "dontstop");
        assert_eq!(letters("(I Can't Get No)"), "icantgetno");
    }
}
