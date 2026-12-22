//! What the user plays and likes, reported to the server that owns the track.
use super::*;
use crate::browser::LibraryView;
use crate::catalog::{media_track, subsonic_track};
use crate::plex::rating_key;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Play {
    Started,
    Playing,
    Paused,
    Stopped,
    /// Long enough to count as a play. Holds the start in milliseconds since 1970.
    Heard(u64),
}

impl Session {
    /// Servers with their own rules count a play from the start and stop events.
    pub fn report(&self, id: &str, play: Play, seconds: f64, duration: f64) -> Result<(), String> {
        let server = &self.server;
        let seconds = seconds.max(0.);
        match &*self.login {
            Login::Local(files) if matches!(play, Play::Heard(_)) => files.heard(id)?,
            Login::Subsonic { .. } => {
                let time;
                let args: &[_] = match play {
                    Play::Started => &[("id", id), ("submission", "false")],
                    Play::Heard(at) => {
                        time = at.to_string();
                        &[("id", id), ("submission", "true"), ("time", &time)]
                    }
                    _ => return Ok(()),
                };
                self.subsonic_json("scrobble", args)?;
            }
            Login::MediaBrowser { headers, .. } => {
                let route = match play {
                    Play::Started => "Sessions/Playing",
                    Play::Playing | Play::Paused => "Sessions/Playing/Progress",
                    Play::Stopped => "Sessions/Playing/Stopped",
                    Play::Heard(_) => return Ok(()),
                };
                if !media_browser_id(id) {
                    return Err(INVALID.into());
                }
                send(
                    server
                        .client
                        .post(server.url(route))
                        .headers(headers.clone())
                        .json(&json!({
                            "ItemId": id, "MediaSourceId": id, "CanSeek": true,
                            "PlayMethod": "DirectPlay", "IsPaused": play == Play::Paused,
                            "PositionTicks": (seconds * 1e7) as u64,
                        })),
                )?;
            }
            Login::Plex(account) if rating_key(id) => {
                let state = match play {
                    Play::Started | Play::Playing => "playing",
                    Play::Paused => "paused",
                    Play::Stopped => "stopped",
                    Play::Heard(_) => return Ok(()),
                };
                let request = server.client.get(server.url("./:/timeline")).query(&[
                    ("ratingKey", id),
                    ("key", &format!("/library/metadata/{id}")),
                    ("state", state),
                    ("time", &((seconds * 1e3) as u64).to_string()),
                    ("duration", &((duration.max(0.) * 1e3) as u64).to_string()),
                ]);
                checked(account.request(server, request)?)?;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn favorites(&self, id: &str) -> bool {
        match &*self.login {
            Login::Plex(_) => rating_key(id),
            Login::Subsonic { .. }
            | Login::MediaBrowser { .. }
            | Login::Local(_)
            | Login::Radio(_) => true,
            Login::WebDav { .. } | Login::Audiobookshelf(_) => false,
        }
    }

    pub fn set_favorite(&self, id: &str, favorite: bool) -> Result<(), String> {
        if !self.favorites(id) {
            return Err("This action is unavailable.".into());
        }
        let server = &self.server;
        match &*self.login {
            Login::Local(files) => files.set_favorite(id, favorite)?,
            Login::Radio(stations) => stations.set_favorite(id, favorite),
            Login::Subsonic { .. } => {
                self.subsonic_json(if favorite { "star" } else { "unstar" }, &[("id", id)])?;
            }
            Login::MediaBrowser { headers, user } => {
                if !media_browser_id(id) {
                    return Err(INVALID.into());
                }
                let url = server.url(&format!("Users/{}/FavoriteItems/{id}", path_id(user)?));
                let request = if favorite {
                    server.client.post(url)
                } else {
                    server.client.delete(url)
                };
                send(request.headers(headers.clone()))?;
            }
            Login::Plex(account) => {
                // A rating of ten is the heart in Plex apps. Minus one clears it.
                let request = server.client.put(server.url("./:/rate")).query(&[
                    ("identifier", "com.plexapp.plugins.library"),
                    ("key", id),
                    ("rating", if favorite { "10" } else { "-1" }),
                ]);
                checked(account.request(server, request)?)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Every track of an album or a playlist, or of all albums of an artist.
    /// The view is the one that lists the albums, playlists or artists.
    pub fn collect(
        &self,
        library: &str,
        id: &str,
        view: LibraryView,
    ) -> Result<Vec<Track>, String> {
        const MOST: usize = 5000;
        let id = path_id(id)?;
        let mut albums = Vec::new();
        if view == LibraryView::Artists {
            let mut cursor = Cursor::default();
            loop {
                let (items, _, more) =
                    self.catalog(library, LibraryView::Albums, id, "", &mut cursor)?;
                albums.extend(items.into_iter().map(|item| item.id));
                if !more || albums.len() > MOST {
                    break;
                }
            }
        } else {
            albums.push(id.to_owned());
        }
        let view = match view {
            LibraryView::Playlists => LibraryView::Playlist,
            _ => LibraryView::Tracks,
        };
        let mut tracks = Vec::new();
        for album in albums {
            let mut cursor = Cursor::default();
            loop {
                let (_, page, more) = self.catalog(library, view, &album, "", &mut cursor)?;
                tracks.extend(page);
                if tracks.len() > MOST {
                    return Err("Too many tracks.".into());
                }
                if !more {
                    break;
                }
            }
        }
        Ok(tracks)
    }

    /// Tracks that go well with this one, as the server sees it.
    pub fn similar(&self, id: &str) -> Result<Vec<Track>, String> {
        const COUNT: &str = "50";
        let mut tracks =
            match &*self.login {
                Login::Subsonic { .. } => {
                    let songs = |data: &Value, key: &str| {
                        let songs = data[key]["song"].as_array().map_or(&[][..], Vec::as_slice);
                        songs
                            .iter()
                            .map(subsonic_track)
                            .collect::<Result<Vec<_>, _>>()
                    };
                    let similar = self
                        .subsonic_json("getSimilarSongs", &[("id", id), ("count", COUNT)])
                        .and_then(|data| songs(&data, "similarSongs"))
                        .unwrap_or_default();
                    // Many servers know nothing similar without an outside service.
                    let genre = if similar.is_empty() {
                        self.details(id)?.and_then(|t| t.genre)
                    } else {
                        None
                    };
                    match genre {
                        Some(genre) => {
                            let genre = genre.split(", ").next().unwrap_or_default();
                            let args = [("size", COUNT), ("genre", genre)];
                            songs(&self.subsonic_json("getRandomSongs", &args)?, "randomSongs")?
                        }
                        None => similar,
                    }
                }
                Login::MediaBrowser { headers, user } => {
                    if !media_browser_id(id) {
                        return Err(INVALID.into());
                    }
                    let url = self.server.url(&format!("Songs/{id}/InstantMix"));
                    let data = json(self.server.client.get(url).headers(headers.clone()).query(
                        &[
                            ("userId", user.as_str()),
                            ("limit", COUNT),
                            ("fields", "Genres,MediaStreams"),
                        ],
                    ))?;
                    let items = data["Items"].as_array().ok_or(INVALID)?;
                    items.iter().map(media_track).collect::<Result<_, _>>()?
                }
                Login::Local(files) => files.similar(id),
                Login::Radio(_) => Vec::new(),
                Login::Plex(account) => account.similar(&self.server, id)?,
                Login::WebDav { .. } | Login::Audiobookshelf(_) => Vec::new(),
            };
        tracks.retain(|t| t.id != id);
        Ok(tracks)
    }

    /// The full entry of one track, for saved IDs outside the current catalog page.
    pub fn details(&self, id: &str) -> Result<Option<Track>, String> {
        match &*self.login {
            Login::Subsonic { .. } => {
                let data = self.subsonic_json("getSong", &[("id", id)])?;
                subsonic_track(&data["song"]).map(Some)
            }
            Login::MediaBrowser { headers, user } => {
                if !media_browser_id(id) {
                    return Err(INVALID.into());
                }
                let data = json(
                    self.server
                        .client
                        .get(self.server.url("Items"))
                        .headers(headers.clone())
                        .query(&[
                            ("userId", user.as_str()),
                            ("ids", id),
                            ("fields", "Genres,MediaStreams"),
                        ]),
                )?;
                data["Items"].get(0).map(media_track).transpose()
            }
            Login::Plex(account) => account.details(&self.server, id),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;

    const JSON: &str = "application/json";
    const OK: &str = r#"{"subsonic-response":{"status":"ok"}}"#;

    #[test]
    fn a_subsonic_play_is_announced_and_counted_once() {
        let (url, server) = mock(vec![
            (JSON, OK),
            (JSON, OK),
            (JSON, OK),
            (JSON, OK),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","song":{"id":"a1","title":"T","coverArt":"c",
                "starred":"2026-01-01T00:00:00Z","replayGain":{"trackGain":-7.5,"trackPeak":0.9,"albumGain":"-6"}}}}"#,
            ),
        ]);
        let session = navidrome(&url, "fixture").unwrap();
        session.report("a1", Play::Started, 0., 60.).unwrap();
        session.report("a1", Play::Playing, 10., 60.).unwrap();
        session.report("a1", Play::Heard(1234), 30., 60.).unwrap();
        session.report("a1", Play::Stopped, 60., 60.).unwrap();
        session.set_favorite("a1", false).unwrap();
        let track = session.details("a1").unwrap().unwrap();
        assert!(track.favorite);
        assert_eq!(track.cover_id.as_deref(), Some("c"));
        let gain = Gain {
            track: Some(-7.5),
            track_peak: Some(0.9),
            album: Some(-6.),
            album_peak: None,
        };
        assert_eq!(track.gain, gain);
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(
            requests[1].contains("rest/scrobble.view") && requests[1].contains("submission=false")
        );
        assert!(requests[2].contains("submission=true&time=1234"));
        assert!(requests[3].contains("rest/unstar.view"));
    }

    #[test]
    fn a_jellyfin_play_has_a_start_and_an_end() {
        let user = r#"{"AccessToken":"t","User":{"Id":"0a"}}"#;
        let item = r#"{"Items":[{"Id":"b1","Name":"T","NormalizationGain":-3.25,"UserData":{"IsFavorite":true}}]}"#;
        let (url, server) = mock(vec![
            (JSON, user),
            (JSON, ""),
            (JSON, ""),
            (JSON, ""),
            (JSON, "{}"),
            (JSON, item),
        ]);
        let session = emby(&url, "u", "p").unwrap();
        session.report("b1", Play::Started, 0., 60.).unwrap();
        session.report("b1", Play::Paused, 1.5, 60.).unwrap();
        session.report("b1", Play::Heard(1), 30., 60.).unwrap();
        session.report("b1", Play::Stopped, 60., 60.).unwrap();
        session.set_favorite("b1", true).unwrap();
        assert!(session.report("../x", Play::Started, 0., 1.).is_err());
        let track = session.details("b1").unwrap().unwrap();
        assert_eq!((track.gain.track, track.favorite), (Some(-3.25), true));
        let requests = server.join().unwrap();
        assert!(requests[1].contains("/emby/Sessions/Playing "));
        assert!(requests[2].contains("/Progress ") && requests[2].contains(r#""IsPaused":true"#));
        assert!(requests[2].contains(r#""PositionTicks":15000000"#));
        assert!(requests[3].contains("/Stopped "));
        assert!(
            requests[4].starts_with("POST ") && requests[4].contains("Users/0a/FavoriteItems/b1 ")
        );
    }
}
