//! What a server knows about an artist beyond the albums.
use super::*;
use crate::browser::{LibraryItem, LibraryView};
use crate::catalog::{Page, item_id, media_track, optional_items, subsonic_track};
use std::cmp::Reverse;

const MOST: usize = 50;

impl Session {
    /// Artists that go well with this one.
    pub(super) fn relatives(&self, id: &str) -> Result<Page, String> {
        let id = path_id(id)?;
        let item = |id: &Value, name: &Value, cover: Option<&str>| {
            let id = item_id(id)?;
            path_id(&id)?;
            Ok::<_, String>(LibraryItem {
                id,
                title: required(name)?.into(),
                subtitle: String::new(),
                cover_id: cover.map(str::to_owned),
                library_index: 0,
            })
        };
        let items = match &*self.login {
            Login::Subsonic { .. } => {
                let count = MOST.to_string();
                let data =
                    self.subsonic_json("getArtistInfo2", &[("id", id), ("count", &count)])?;
                optional_items(&data["artistInfo2"]["similarArtist"])?
                    .iter()
                    .map(|a| item(&a["id"], &a["name"], a["coverArt"].as_str()))
                    .collect::<Result<_, _>>()?
            }
            Login::MediaBrowser { headers, user } => {
                let request = (self.server.client)
                    .get(self.server.url(&format!("Items/{id}/Similar")))
                    .headers(headers.clone())
                    .query(&[("userId", user.as_str()), ("limit", &MOST.to_string())]);
                let data = json(request)?;
                optional_items(&data["Items"])?
                    .iter()
                    .filter(|a| a["Type"] == "MusicArtist")
                    .map(|a| {
                        let cover = a["Id"]
                            .as_str()
                            .filter(|_| a["ImageTags"]["Primary"].is_string());
                        item(&a["Id"], &a["Name"], cover)
                    })
                    .collect::<Result<_, _>>()?
            }
            Login::Plex(account) => account.relatives(&self.server, id)?,
            Login::Local(files) => files.relatives(id)?,
            _ => Vec::new(),
        };
        Ok((items, Vec::new(), false))
    }

    /// The best known tracks of an artist, or else those that the user plays most.
    pub fn top_songs(&self, library: &str, id: &str, name: &str) -> Result<Vec<Track>, String> {
        let id = path_id(id)?;
        let count = MOST.to_string();
        match &*self.login {
            Login::Subsonic { .. } => {
                let args = [("artist", name), ("count", &*count)];
                let data = self.subsonic_json("getTopSongs", &args).unwrap_or_default();
                let songs = optional_items(&data["topSongs"]["song"])?;
                if !songs.is_empty() {
                    return songs.iter().map(subsonic_track).collect();
                }
                // Servers without an outside service know only their own counts.
                let data = self.subsonic_json("getArtist", &[("id", id)])?;
                let mut songs = Vec::new();
                for album in optional_items(&data["artist"]["album"])?.iter().take(30) {
                    let data =
                        self.subsonic_json("getAlbum", &[("id", &item_id(&album["id"])?)])?;
                    songs.extend(optional_items(&data["album"]["song"])?.iter().cloned());
                }
                songs.sort_by_key(|song| Reverse(song["playCount"].as_u64()));
                songs.iter().take(MOST).map(subsonic_track).collect()
            }
            Login::MediaBrowser { headers, user } => {
                let request = (self.server.client.get(self.server.url("Items")))
                    .headers(headers.clone())
                    .query(&[
                        ("userId", user.as_str()),
                        ("parentId", path_id(library)?),
                        ("artistIds", id),
                        ("recursive", "true"),
                        ("includeItemTypes", "Audio"),
                        ("fields", "Genres,MediaStreams"),
                        ("sortBy", "PlayCount,SortName"),
                        ("sortOrder", "Descending,Ascending"),
                        ("limit", &count),
                    ]);
                let data = json(request)?;
                (optional_items(&data["Items"])?.iter().map(media_track)).collect()
            }
            Login::Plex(account) => account.top_songs(&self.server, library, id),
            Login::Local(files) => files.top_songs(id),
            _ => Ok(Vec::new()),
        }
    }

    /// Music by this artist and others like it.
    pub fn artist_radio(&self, library: &str, id: &str, name: &str) -> Result<Vec<Track>, String> {
        let known = match &*self.login {
            Login::Subsonic { .. } => {
                let args = [("id", path_id(id)?), ("count", "50")];
                let data = (self.subsonic_json("getSimilarSongs2", &args)).unwrap_or_default();
                let songs = optional_items(&data["similarSongs2"]["song"])?;
                songs
                    .iter()
                    .map(subsonic_track)
                    .collect::<Result<Vec<_>, _>>()?
            }
            _ => Vec::new(),
        };
        if !known.is_empty() {
            return Ok(known);
        }
        let mut own = self.top_songs(library, id, name)?;
        if own.is_empty() {
            own = self.collect(library, id, LibraryView::Artists)?;
        }
        fastrand::shuffle(&mut own);
        let mut tracks = Vec::new();
        for seed in own.iter().take(3) {
            tracks.extend(
                self.similar(&seed.id)
                    .unwrap_or_default()
                    .into_iter()
                    .take(15),
            );
        }
        let mut seen = std::collections::HashSet::new();
        own.truncate(10);
        tracks.extend(own);
        tracks.retain(|t| seen.insert(t.id.clone()));
        fastrand::shuffle(&mut tracks);
        Ok(tracks)
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::mock;

    const JSON: &str = "application/json";

    #[test]
    fn a_server_without_charts_sorts_by_its_own_plays() {
        let (base, worker) = mock(vec![
            (JSON, r#"{"subsonic-response":{"status":"ok"}}"#),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","topSongs":{}}}"#,
            ),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","artist":{"album":[{"id":"x"},{"id":"y"}]}}}"#,
            ),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","album":{"song":[{"id":"1","title":"A"},
                {"id":"2","title":"B","playCount":3}]}}}"#,
            ),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","album":{"song":[
                {"id":"3","title":"C","playCount":7}]}}}"#,
            ),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","artistInfo2":{"similarArtist":[
                {"id":"b2","name":"Bo","coverArt":"ar-b2"}]}}}"#,
            ),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","similarSongs2":{"song":[{"id":"9","title":"Z"}]}}}"#,
            ),
        ]);
        let session = crate::navidrome(&base, "sample").unwrap();
        let top = session.top_songs("0", "a1", "Ann").unwrap();
        let titles: Vec<_> = top.iter().map(|t| &*t.title).collect();
        assert_eq!(titles, ["C", "B", "A"]);
        let (artists, _, _) = session.relatives("a1").unwrap();
        assert_eq!(
            (&*artists[0].id, artists[0].cover_id.as_deref()),
            ("b2", Some("ar-b2"))
        );
        assert_eq!(session.artist_radio("0", "a1", "Ann").unwrap()[0].id, "9");
        assert!(worker.join().unwrap()[1].contains("artist=Ann"));
    }
}
