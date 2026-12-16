//! Public clients with a single-use PKCE S256 flow in the system browser.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};

pub struct OAuth {
    url: Url,
    redirect: Url,
    client: String,
    token: String,
    state: String,
    verifier: String,
    expires: Instant,
}

pub struct OAuthTokens {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_in: u64,
}

const REJECTED: &str = "Sign-in cancelled, expired or invalid.";

impl OAuth {
    pub fn begin(service: &str, client_id: &str, redirect: &str) -> Result<Self, String> {
        let (auth, token, scope) = match service {
            "Spotify" => (
                "https://accounts.spotify.com/authorize",
                "https://accounts.spotify.com/api/token",
                "streaming",
            ),
            "TIDAL" => (
                "https://login.tidal.com/authorize",
                "https://auth.tidal.com/v1/oauth2/token",
                "user.read",
            ),
            _ => return Err(REJECTED.into()),
        };
        let redirect = Url::parse(redirect).map_err(|_| REJECTED)?;
        let loopback = redirect.scheme() == "http"
            && redirect.host_str() == Some("127.0.0.1")
            && redirect.port().is_some_and(|p| p != 0);
        let mobile = matches!(
            redirect.scheme(),
            "app.ferrodeck.ios" | "app.ferrodeck.android"
        ) && redirect.host_str() == Some("auth")
            && redirect.port().is_none();
        if !client_id.trim().is_empty()
            && (loopback || mobile)
            && redirect.username().is_empty()
            && redirect.password().is_none()
            && redirect.query().is_none()
            && redirect.fragment().is_none()
            && redirect.path() == format!("/{}", service.to_ascii_lowercase())
        {
            let random = || {
                let mut buf = [0; 32];
                SystemRandom::new().fill(&mut buf).map_err(|_| REJECTED)?;
                Ok::<String, String>(BASE64.encode(buf))
            };
            let state = random()?;
            let verifier = random()?;
            let challenge = BASE64.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
            let mut url = Url::parse(auth).unwrap();
            url.query_pairs_mut().extend_pairs([
                ("response_type", "code"),
                ("client_id", client_id),
                ("redirect_uri", redirect.as_str()),
                ("scope", scope),
                ("code_challenge_method", "S256"),
                ("code_challenge", &challenge),
                ("state", &state),
            ]);
            return Ok(Self {
                url,
                redirect,
                client: client_id.into(),
                token: token.into(),
                state,
                verifier,
                expires: Instant::now() + Duration::from_secs(300),
            });
        }
        Err("Check the client ID and registered redirect URI.".into())
    }

    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    pub fn finish(self, callback: &str) -> Result<OAuthTokens, String> {
        let mut url = Url::parse(callback).map_err(|_| REJECTED)?;
        let mut code = None;
        let mut state = None;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "code" if code.is_none() && !value.is_empty() => code = Some(value.into_owned()),
                "state" if state.is_none() => state = Some(value.into_owned()),
                "code" | "state" | "error" => return Err(REJECTED.into()),
                _ => {}
            }
        }
        url.set_query(None);
        if url != self.redirect
            || Instant::now() >= self.expires
            || state.as_deref() != Some(&self.state)
        {
            return Err(REJECTED.into());
        }
        let endpoint = Server::new(&self.token)?;
        let response = json(endpoint.client.post(self.token).form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_deref().ok_or(REJECTED)?),
            ("client_id", &self.client),
            ("redirect_uri", self.redirect.as_str()),
            ("code_verifier", &self.verifier),
        ]))?;
        if !required(&response["token_type"])?.eq_ignore_ascii_case("bearer") {
            return Err(INVALID.into());
        }
        Ok(OAuthTokens {
            access: required(&response["access_token"])?.into(),
            refresh: response["refresh_token"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            expires_in: response["expires_in"]
                .as_u64()
                .filter(|&n| n > 0)
                .ok_or(INVALID)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_binds_provider_client_and_single_callback() {
        let redirect = "app.ferrodeck.ios://auth/spotify";
        assert!(OAuth::begin("TIDAL", "client", redirect).is_err());
        for uri in [
            "http://localhost:9000/spotify",
            "http://example.org:9000/spotify",
            "app.ferrodeck.ios://auth/spotify?x=1",
        ] {
            assert!(OAuth::begin("Spotify", "client", uri).is_err());
        }
        let mut oauth = OAuth::begin("Spotify", "client", redirect).unwrap();
        assert!(!oauth.url().contains(&oauth.verifier));
        assert!(oauth.url().contains("code_challenge_method=S256"));
        let (url, server) = crate::tests::mock(vec![(
            "application/json",
            r#"{"token_type":"Bearer","access_token":"a","expires_in":3600}"#,
        )]);
        oauth.token = url;
        let callback = format!("{redirect}?state={}&code=abc", oauth.state);
        let verifier = oauth.verifier.clone();
        let result = oauth.finish(&callback).unwrap();
        assert_eq!(result.access, "a");
        let requests = server.join().unwrap();
        assert!(requests[0].contains(&format!("code_verifier={verifier}")));
    }

    #[test]
    fn rejects_wrong_destination_state_duplicates_and_expired_attempts() {
        let uri = "app.ferrodeck.android://auth/tidal";
        for i in 0..5 {
            let mut attempt = OAuth::begin("TIDAL", "client", uri).unwrap();
            let callback = format!("{uri}?code=x&state={}", attempt.state);
            let invalid = match i {
                0 => callback.replace("tidal", "spotify"),
                1 => callback.replace(&attempt.state, "bad"),
                2 => callback + "&code=y",
                3 => callback + "&error=cancelled",
                _ => {
                    attempt.expires = Instant::now();
                    callback
                }
            };
            assert!(attempt.finish(&invalid).is_err());
        }
    }
}
