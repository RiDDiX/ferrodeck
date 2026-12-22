//! Lyrics kept by the server that owns the track, or found in a public database.
use super::*;
use ferrodeck_core::Lyrics;

const LARGEST: u64 = 512 * 1024;

impl Session {
    /// Titles help servers that only know lyrics by name.
    pub fn lyrics(&self, id: &str, artist: &str, title: &str) -> Result<Option<Lyrics>, String> {
        let server = &self.server;
        let lyrics = match &*self.login {
            Login::Subsonic { .. } => {
                // Older servers do not know this call and answer with an error.
                let by_id = self.subsonic_json("getLyricsBySongId", &[("id", id)]);
                match by_id.ok().and_then(|data| structured(&data["lyricsList"])) {
                    Some(lyrics) => Some(lyrics),
                    None if artist.is_empty() || title.is_empty() => None,
                    None => {
                        let data = self
                            .subsonic_json("getLyrics", &[("artist", artist), ("title", title)])?;
                        data["lyrics"]["value"].as_str().map(Lyrics::parse)
                    }
                }
            }
            Login::MediaBrowser { headers, .. } => {
                if !media_browser_id(id) {
                    return Err(INVALID.into());
                }
                let url = server.url(&format!("Audio/{id}/Lyrics"));
                text(perform(server.client.get(url).headers(headers.clone()))?)?
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                    .and_then(|data| timed(&data["Lyrics"], "Start", "Text", 1e7))
            }
            Login::Plex(account) => match account.lyrics(server, id)? {
                Some(request) => {
                    text(account.request(server, request)?)?.map(|text| Lyrics::parse(&text))
                }
                None => None,
            },
            Login::WebDav { user, password } => {
                let request = server.client.get(webdav::lyrics_url(server, id)?);
                let request = request.basic_auth(user, Some(password.as_str()));
                text(perform(request)?)?.map(|text| Lyrics::parse(&text))
            }
            Login::Audiobookshelf(_) | Login::Local(_) | Login::Radio(_) => None,
        };
        Ok(lyrics.filter(|l| !l.is_empty()))
    }
}

/// Missing lyrics are no error.
fn text(response: Response) -> Result<Option<String>, String> {
    if response.status() == 404 {
        return Ok(None);
    }
    let data = limited(checked(response)?, LARGEST)?;
    Ok(Some(String::from_utf8_lossy(&data).into_owned()))
}

fn timed(lines: &Value, start: &str, text: &str, scale: f64) -> Option<Lyrics> {
    let lines = lines.as_array().filter(|l| !l.is_empty())?;
    let words = |line: &Value| line[text].as_str().unwrap_or_default().trim().to_owned();
    let synced: Option<Vec<_>> = lines
        .iter()
        .map(|line| Some((line[start].as_f64()? / scale, words(line))))
        .collect();
    Some(match synced {
        Some(lines) => Lyrics::synced(lines),
        None => Lyrics::plain(&lines.iter().map(words).collect::<Vec<_>>().join("\n")),
    })
}

/// The OpenSubsonic extension. Lines with times come first.
fn structured(list: &Value) -> Option<Lyrics> {
    let versions = list["structuredLyrics"].as_array()?;
    let best = (versions.iter().find(|l| l["synced"] == true)).or_else(|| versions.first())?;
    let mut lyrics = timed(&best["line"], "start", "value", 1e3)?;
    // A positive offset shows the lines earlier.
    let offset = best["offset"].as_f64().unwrap_or(0.) / 1e3;
    for (at, _) in &mut lyrics.lines {
        *at = f64::max(*at - offset, 0.);
    }
    lyrics.synced &= best["synced"] != false;
    Some(lyrics)
}

/// Ask lrclib.net. It learns the title, artist, album and length of the track.
pub fn find_lyrics(
    title: &str,
    artist: &str,
    album: &str,
    seconds: f64,
) -> Result<Option<String>, String> {
    search(
        &Server::new("https://lrclib.net")?,
        title,
        artist,
        album,
        seconds,
    )
}

fn search(
    server: &Server,
    title: &str,
    artist: &str,
    album: &str,
    seconds: f64,
) -> Result<Option<String>, String> {
    let length = (seconds.round() as u64).to_string();
    let mut query = vec![("track_name", title), ("artist_name", artist)];
    if !album.is_empty() {
        query.push(("album_name", album));
    }
    if seconds > 0. {
        query.push(("duration", &length));
    }
    let request = server
        .client
        .get(server.url("api/get"))
        .header(reqwest::header::USER_AGENT, "FerroDeck")
        .query(&query);
    let Some(text) = text(perform(request)?)? else {
        return Ok(None);
    };
    let data: Value = serde_json::from_str(&text).map_err(|_| INVALID)?;
    let words = |key: &str| (data[key].as_str().filter(|s| !s.trim().is_empty())).map(Into::into);
    Ok(words("syncedLyrics").or_else(|| words("plainLyrics")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;

    const JSON: &str = "application/json";

    #[test]
    fn subsonic_lyrics_by_id_then_by_name() {
        let (url, server) = mock(vec![
            (JSON, r#"{"subsonic-response":{"status":"ok"}}"#),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[
                {"synced":false,"line":[{"value":"Plain"}]},
                {"synced":true,"offset":100,"line":[{"start":1100,"value":"One "},{"start":2600,"value":"Two"}]}]}}}"#,
            ),
            (JSON, r#"{"subsonic-response":{"status":"failed"}}"#),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","lyrics":{"value":"La\nla"}}}"#,
            ),
        ]);
        let session = navidrome(&url, "fixture").unwrap();
        let lyrics = session.lyrics("a1", "", "").unwrap().unwrap();
        assert_eq!(lyrics.lines, [(1., "One".into()), (2.5, "Two".into())]);
        assert!(lyrics.synced);
        let lyrics = session.lyrics("a1", "Some One", "T").unwrap().unwrap();
        assert!(!lyrics.synced && lyrics.lines.len() == 2);
        let requests = server.join().unwrap();
        assert!(requests[1].contains("rest/getLyricsBySongId.view"));
        assert!(requests[3].contains("rest/getLyrics.view"));
        assert!(requests[3].contains("artist=Some+One&title=T"));
    }

    #[test]
    fn jellyfin_lyrics_with_and_without_times() {
        let user = r#"{"AccessToken":"t","User":{"Id":"0a"}}"#;
        let (url, server) = mock(vec![
            (JSON, user),
            (
                JSON,
                r#"{"Metadata":{},"Lyrics":[{"Text":"One","Start":15000000},{"Text":"Two","Start":30000000}]}"#,
            ),
            (JSON, r#"{"Lyrics":[{"Text":"One"},{"Text":"Two"}]}"#),
            (JSON, r#"{"Lyrics":[]}"#),
        ]);
        let session = emby(&url, "u", "p").unwrap();
        let synced = session.lyrics("b1", "", "").unwrap().unwrap();
        assert_eq!(synced.lines, [(1.5, "One".into()), (3., "Two".into())]);
        assert!(!session.lyrics("b1", "", "").unwrap().unwrap().synced);
        assert_eq!(session.lyrics("b1", "", "").unwrap(), None);
        assert!(server.join().unwrap()[1].contains("Audio/b1/Lyrics "));
        assert!(session.lyrics("../b", "", "").is_err());
    }

    #[test]
    fn the_database_gets_only_the_track() {
        let (url, server) = mock(vec![(
            JSON,
            r#"{"syncedLyrics":null,"plainLyrics":"La la","instrumental":false}"#,
        )]);
        let found = search(&Server::new(&url).unwrap(), "A & B", "C", "", 61.6).unwrap();
        assert_eq!(found.as_deref(), Some("La la"));
        let request = server.join().unwrap().remove(0);
        let line = "/api/get?track_name=A+%26+B&artist_name=C&duration=62 ";
        assert!(request.contains(line) && request.contains("user-agent: FerroDeck\r\n"));
    }
}
