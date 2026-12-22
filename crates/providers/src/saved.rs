//! Sign-ins for the system credential store. Plex keeps its own device key.
use super::*;
use zeroize::Zeroizing;

/// Contains secrets. Store it only in the system credential store.
pub type Credential = Zeroizing<Vec<u8>>;

const UNREADABLE: &str = "Could not read the saved sign-in.";

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    Some(headers.get(name)?.to_str().ok()?.to_owned())
}

pub(super) fn encode(server: &Server, kind: &str, user: &str, secrets: [&str; 2]) -> Credential {
    let data = json!([server.base.as_str(), kind, user, secrets]);
    Zeroizing::new(data.to_string().into_bytes())
}

impl Session {
    pub fn credential(&self) -> Option<Credential> {
        let save = |kind, user: &str, secrets| Some(encode(&self.server, kind, user, secrets));
        match &*self.login {
            Login::Local(_) | Login::Radio(_) => None,
            Login::Plex(_) => None,
            Login::WebDav { user, password } => save("WebDAV", user, [password, ""]),
            Login::MediaBrowser { headers, user } => {
                let auth = Zeroizing::new(header(headers, "authorization")?);
                let token = Zeroizing::new(header(headers, "x-emby-token").unwrap_or_default());
                save("MediaBrowser", user, [&auth, &token])
            }
            Login::Audiobookshelf(account) => account.credential(&self.server).ok(),
            Login::Subsonic { service, auth } => match auth {
                SubsonicAuth::Key(key) => save(service, "", [key, ""]),
                SubsonicAuth::Account { username, password } => {
                    save(service, username, [password, ""])
                }
            },
        }
    }

    /// Audiobookshelf replaces its tokens while running. Other services never call this.
    /// Requests wait for the callback, so it must not block.
    pub fn on_renewed(&self, save: impl Fn(Credential) + Send + Sync + 'static) {
        if let Login::Audiobookshelf(account) = &*self.login {
            let _ = account.renewed.set(Box::new(save));
        }
    }
}

/// Rebuild a session without contacting the server.
pub fn restore(data: &[u8]) -> Result<Session, String> {
    let (base, kind, user, secrets): (String, String, String, [String; 2]) =
        serde_json::from_slice(data).map_err(|_| UNREADABLE)?;
    let [secret, extra] = secrets.map(Zeroizing::new);
    let login = match kind.as_str() {
        "WebDAV" => Login::WebDav {
            user,
            password: secret,
        },
        "MediaBrowser" => {
            let mut headers = HeaderMap::new();
            headers.insert(AUTHORIZATION, sensitive(&secret)?);
            if !extra.is_empty() {
                headers.insert("X-Emby-Token", sensitive(&extra)?);
            }
            Login::MediaBrowser { headers, user }
        }
        "Audiobookshelf" => {
            Login::Audiobookshelf(bookshelf::Account::restore(user, &secret, &extra)?)
        }
        name => {
            let service = ["Navidrome", "Airsonic", "OpenSubsonic"]
                .into_iter()
                .find(|s| *s == name)
                .ok_or(UNREADABLE)?;
            let auth = if user.is_empty() {
                SubsonicAuth::Key(secret.to_string())
            } else {
                SubsonicAuth::Account {
                    username: user,
                    password: secret.to_string(),
                }
            };
            Login::Subsonic { service, auth }
        }
    };
    Ok(Session {
        server: Server::new(&base)?,
        login: Arc::new(login),
    })
}
