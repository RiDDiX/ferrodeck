//! Track lists that follow rules instead of a fixed order.
use super::*;
use crate::browser::{LibraryItem, LibraryView};
use crate::catalog::{genre_name, media_track, optional_items, subsonic_track};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum MixOrder {
    #[default]
    Random,
    Newest,
    /// These two need the plays that the source counted.
    Frequent,
    Recent,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mix {
    pub name: String,
    /// The source and its library.
    pub scope: String,
    pub library: String,
    /// The ID and the name of a genre. Empty for all.
    pub genre: String,
    pub genre_name: String,
    /// Zero leaves the years open.
    pub from: u32,
    pub to: u32,
    pub favorites: bool,
    pub order: MixOrder,
    pub count: usize,
}

impl Mix {
    pub(super) fn covers(&self, year: Option<u32>) -> bool {
        (self.from == 0 && self.to == 0)
            || year.is_some_and(|y| y >= self.from && (self.to == 0 || y <= self.to))
    }
}

impl Session {
    /// Whether this source can follow rules.
    pub fn mixes(&self) -> bool {
        matches!(
            *self.login,
            Login::Local(_) | Login::Subsonic { .. } | Login::MediaBrowser { .. } | Login::Plex(_)
        )
    }

    pub fn genres(&self, library: &str) -> Result<Vec<LibraryItem>, String> {
        let mut cursor = Cursor::default();
        let mut genres = Vec::new();
        loop {
            let (page, _, more) =
                self.catalog(library, LibraryView::Genres, "", "", &mut cursor)?;
            genres.extend(page);
            if !more || genres.len() > 5000 {
                return Ok(genres);
            }
        }
    }

    pub fn mix(&self, mix: &Mix) -> Result<Vec<Track>, String> {
        let mix = &Mix {
            count: mix.count.clamp(1, LIMIT),
            ..mix.clone()
        };
        match &*self.login {
            Login::Local(files) => files.mix(mix),
            Login::Subsonic { .. } => self.subsonic_mix(mix),
            Login::Plex(account) => account.mix(&self.server, mix),
            Login::MediaBrowser { headers, user } => {
                let sort = match mix.order {
                    MixOrder::Random => "Random",
                    MixOrder::Newest => "DateCreated",
                    MixOrder::Frequent => "PlayCount",
                    MixOrder::Recent => "DatePlayed",
                };
                let mut filters = Vec::new();
                if mix.favorites {
                    filters.push("IsFavorite");
                }
                if matches!(mix.order, MixOrder::Frequent | MixOrder::Recent) {
                    filters.push("IsPlayed");
                }
                let mut request = self
                    .server
                    .client
                    .get(self.server.url("Items"))
                    .headers(headers.clone())
                    .query(&[
                        ("userId", user.as_str()),
                        ("parentId", &mix.library),
                        ("recursive", "true"),
                        ("includeItemTypes", "Audio"),
                        ("fields", "Genres,MediaStreams"),
                        ("sortBy", sort),
                        ("sortOrder", "Descending"),
                        ("limit", &mix.count.to_string()),
                        ("filters", &filters.join(",")),
                    ]);
                if !mix.genre.is_empty() {
                    request = request.query(&[("genreIds", &mix.genre)]);
                }
                if mix.from > 0 || mix.to > 0 {
                    // The servers want every single year.
                    let last = if mix.to == 0 { 2100 } else { mix.to.min(2100) };
                    let years: Vec<_> =
                        (mix.from.max(1900)..=last).map(|y| y.to_string()).collect();
                    request = request.query(&[("years", years.join(","))]);
                }
                let data = json(request)?;
                let items = data["Items"].as_array().ok_or(INVALID)?;
                items.iter().map(media_track).collect()
            }
            _ => Err("This action is unavailable.".into()),
        }
    }

    fn subsonic_mix(&self, mix: &Mix) -> Result<Vec<Track>, String> {
        let genre = match mix.genre.as_str() {
            "" => String::new(),
            id => genre_name(id)?,
        };
        let mut songs = Vec::new();
        if mix.favorites {
            let data = self.subsonic_json("getStarred2", &[("musicFolderId", &mix.library)])?;
            songs = optional_items(&data["starred2"]["song"])?.to_vec();
            songs.retain(|s| genre.is_empty() || has_genre(s, &genre));
        } else if mix.order == MixOrder::Random {
            let (count, from, to) = (
                mix.count.to_string(),
                mix.from.to_string(),
                mix.to.to_string(),
            );
            let mut args = vec![("size", count.as_str()), ("musicFolderId", &mix.library)];
            if !genre.is_empty() {
                args.push(("genre", &genre));
            }
            if mix.from > 0 {
                args.push(("fromYear", &from));
            }
            if mix.to > 0 {
                args.push(("toYear", &to));
            }
            let data = self.subsonic_json("getRandomSongs", &args)?;
            songs = optional_items(&data["randomSongs"]["song"])?.to_vec();
        } else if !genre.is_empty() {
            for page in 0..25 {
                let data = self.subsonic_json(
                    "getSongsByGenre",
                    &[
                        ("genre", &genre),
                        ("musicFolderId", &mix.library),
                        ("count", &LIMIT.to_string()),
                        ("offset", &(page * LIMIT).to_string()),
                    ],
                )?;
                let found = optional_items(&data["songsByGenre"]["song"])?;
                songs.extend_from_slice(found);
                if found.len() < LIMIT {
                    break;
                }
            }
        } else {
            songs = self.songs_of_albums(mix)?;
        }
        songs.retain(|s| mix.covers(positive(&s["year"])));
        // Text in this form sorts by time.
        let time = |s: &Value, key: &str| s[key].as_str().unwrap_or_default().to_owned();
        let plays = |s: &Value| s["playCount"].as_u64().unwrap_or(0);
        match mix.order {
            MixOrder::Random => fastrand::shuffle(&mut songs),
            MixOrder::Newest => songs.sort_by_cached_key(|s| Reverse(time(s, "created"))),
            MixOrder::Frequent => {
                songs.retain(|s| plays(s) > 0);
                songs.sort_by_key(|s| Reverse(plays(s)));
            }
            MixOrder::Recent => {
                songs.retain(|s| plays(s) > 0);
                songs.sort_by_cached_key(|s| Reverse(time(s, "played")));
            }
        }
        songs.iter().take(mix.count).map(subsonic_track).collect()
    }

    /// The API orders albums, but not songs. The first albums hold the songs in question.
    fn songs_of_albums(&self, mix: &Mix) -> Result<Vec<Value>, String> {
        const MOST_ALBUMS: usize = 60;
        let order = match mix.order {
            MixOrder::Frequent => "frequent",
            MixOrder::Recent => "recent",
            _ => "newest",
        };
        let (mut songs, mut read) = (Vec::new(), 0);
        for page in 0..25 {
            let args = [
                ("type", order),
                ("musicFolderId", &mix.library),
                ("size", &LIMIT.to_string()),
                ("offset", &(page * LIMIT).to_string()),
            ];
            let data = self.subsonic_json("getAlbumList2", &args)?;
            let albums = optional_items(&data["albumList2"]["album"])?;
            for album in albums {
                let year = positive(&album["year"]);
                if year.is_some() && !mix.covers(year) {
                    continue;
                }
                let id = catalog::item_id(&album["id"])?;
                let data = self.subsonic_json("getAlbum", &[("id", &id)])?;
                songs.extend_from_slice(optional_items(&data["album"]["song"])?);
                read += 1;
                if read == MOST_ALBUMS || songs.len() >= mix.count * 4 {
                    return Ok(songs);
                }
            }
            if albums.len() < LIMIT {
                break;
            }
        }
        Ok(songs)
    }
}

fn has_genre(song: &Value, genre: &str) -> bool {
    let all = song["genres"].as_array().into_iter().flatten();
    all.filter_map(|g| g["name"].as_str())
        .chain(song["genre"].as_str())
        .any(|name| name.eq_ignore_ascii_case(genre))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;
    use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};

    const JSON: &str = "application/json";

    fn titles(tracks: Vec<Track>) -> Vec<String> {
        tracks.into_iter().map(|t| t.title).collect()
    }

    #[test]
    fn subsonic_songs_are_picked_from_the_smallest_list_that_holds_them() {
        let reply = |body: &str| format!(r#"{{"subsonic-response":{{"status":"ok",{body}}}}}"#);
        let songs = r#""song":[
            {"id":"1","title":"A","year":1991,"genre":"Jazz","playCount":2,"played":"2026-01-02T00:00:00Z"},
            {"id":"2","title":"B","year":1995,"genres":[{"name":"jazz"}],"playCount":9,"played":"2026-01-01T00:00:00Z"},
            {"id":"3","title":"C","year":2005,"genre":"Jazz","playCount":5},
            {"id":"4","title":"D","genre":"Rock","year":1992}]"#;
        let (starred, random) = (
            reply(&format!(r#""starred2":{{{songs}}}"#)),
            reply(&format!(r#""randomSongs":{{{songs}}}"#)),
        );
        let by_genre = reply(&format!(r#""songsByGenre":{{{songs}}}"#));
        let albums =
            reply(r#""albumList2":{"album":[{"id":"a","year":2020},{"id":"b","year":1992}]}"#);
        let album = reply(&format!(r#""album":{{{songs}}}"#));
        let ok = reply(r#""version":"1""#);
        let (url, server) = mock(vec![
            (JSON, &ok),
            (JSON, &starred),
            (JSON, &random),
            (JSON, &by_genre),
            (JSON, &albums),
            (JSON, &album),
        ]);
        let session = navidrome(&url, "fixture").unwrap();
        let mut mix = Mix {
            library: "0".into(),
            genre: BASE64_URL_SAFE_NO_PAD.encode("Jazz"),
            from: 1990,
            to: 1999,
            favorites: true,
            order: MixOrder::Frequent,
            count: 10,
            ..Mix::default()
        };
        assert_eq!(titles(session.mix(&mix).unwrap()), ["B", "A"]);
        mix.favorites = false;
        mix.order = MixOrder::Random;
        mix.count = 1;
        assert_eq!(session.mix(&mix).unwrap().len(), 1);
        mix.count = 10;
        mix.order = MixOrder::Recent;
        assert_eq!(titles(session.mix(&mix).unwrap()), ["A", "B"]);
        mix.genre.clear();
        assert_eq!(titles(session.mix(&mix).unwrap()), ["A", "B"]);
        let requests = server.join().unwrap();
        assert!(requests[2].contains("getRandomSongs.view"));
        assert!(
            requests[2].contains("size=1&musicFolderId=0&genre=Jazz&fromYear=1990&toYear=1999")
        );
        assert!(requests[3].contains("getSongsByGenre.view") && requests[3].contains("genre=Jazz"));
        assert!(requests[4].contains("type=recent"));
        assert!(
            requests[5].contains("id=b"),
            "the year rules out the first album"
        );
    }

    #[test]
    fn media_browser_does_the_work_itself() {
        let (url, server) = mock(vec![
            (JSON, r#"{"AccessToken":"t","User":{"Id":"0a"}}"#),
            (JSON, r#"{"Items":[{"Id":"b1","Name":"T"}]}"#),
        ]);
        let session = emby(&url, "u", "p").unwrap();
        let mix = Mix {
            library: "m".into(),
            genre: "g1".into(),
            from: 1998,
            to: 2000,
            favorites: true,
            order: MixOrder::Recent,
            count: 9999,
            ..Mix::default()
        };
        assert_eq!(titles(session.mix(&mix).unwrap()), ["T"]);
        let requests = server.join().unwrap();
        for part in [
            "parentId=m&",
            "sortBy=DatePlayed&sortOrder=Descending",
            "limit=200&",
            "filters=IsFavorite%2CIsPlayed",
            "genreIds=g1",
            "years=1998%2C1999%2C2000",
        ] {
            assert!(requests[1].contains(part), "{part} is missing");
        }
    }

    #[test]
    fn open_years_need_no_date_but_a_limit_does() {
        let years = |from, to| Mix {
            from,
            to,
            ..Mix::default()
        };
        assert!(years(0, 0).covers(None));
        assert!(!years(1990, 0).covers(None) && years(1990, 0).covers(Some(2026)));
        assert!(years(0, 1989).covers(Some(1989)) && !years(0, 1989).covers(Some(1990)));
    }
}
