//! Provider-owned playlists are separate from the local mixed-source store.
use super::*;
use crate::browser::LibraryItem;
use crate::catalog::{item_id, media_track, optional_items, subsonic_track};
use crate::plex::rating_key;

#[derive(Clone, Debug)]
pub struct ServerPlaylist {
    pub provider: String,
    pub id: String,
    pub name: String,
}

const UNAVAILABLE: &str = "This action is unavailable.";

fn ordinary_audio(item: &Value) -> bool {
    item["playlistType"] == "audio"
        && (item["smart"] == false || item["smart"] == 0)
        && (item["type"].is_null() || item["type"] == "playlist")
}

pub fn playlist_service<'a>(scope: &'a str, id: &str) -> &'a str {
    let Some((service, _)) = scope.split_once('-') else {
        return "";
    };
    match service {
        "Plex" if rating_key(id) => service,
        "Navidrome" | "Airsonic" | "OpenSubsonic" | "Jellyfin" | "Emby" => service,
        _ => "",
    }
}

/// How a server lists its playlists.
struct Listed {
    id: String,
    name: String,
    tracks: Option<u32>,
    cover: Option<String>,
    editable: bool,
}

impl Session {
    /// The playlists that accept more tracks.
    pub fn server_playlists(&self) -> Result<Vec<ServerPlaylist>, String> {
        let provider = self.cache_scope();
        let lists = self.listed_playlists()?.into_iter();
        Ok(lists
            .filter(|list| list.editable)
            .map(|Listed { id, name, .. }| ServerPlaylist {
                provider: provider.clone(),
                id,
                name,
            })
            .collect())
    }

    /// Every playlist, with those that follow rules or belong to others.
    pub(super) fn playlists(&self) -> Result<Vec<LibraryItem>, String> {
        let lists = self.listed_playlists()?.into_iter();
        Ok(lists
            .map(|list| LibraryItem {
                id: list.id,
                title: list.name,
                subtitle: list.tracks.map(|n| n.to_string()).unwrap_or_default(),
                cover_id: list.cover,
                library_index: 0,
            })
            .collect())
    }

    /// The tracks in the order of the playlist. Videos in it are left out.
    pub(super) fn playlist_tracks(
        &self,
        id: &str,
        cursor: &mut Cursor,
    ) -> Result<(Vec<Track>, bool), String> {
        let id = path_id(id)?;
        let server = &self.server;
        match &*self.login {
            Login::Subsonic { .. } => {
                let data = self.subsonic_limited("getPlaylist", &[("id", id)], 16 << 20)?;
                let songs = optional_items(&data["playlist"]["entry"])?.iter();
                let songs = songs.filter(|s| s["isVideo"] != true && s["isDir"] != true);
                Ok((songs.map(subsonic_track).collect::<Result<_, _>>()?, false))
            }
            Login::MediaBrowser { headers, user } => {
                let data = json(
                    server
                        .client
                        .get(server.url(&format!("Playlists/{id}/Items")))
                        .headers(headers.clone())
                        .query(&[
                            ("UserId", user.as_str()),
                            ("Fields", "Genres,MediaStreams"),
                            ("StartIndex", &cursor.offset.to_string()),
                            ("Limit", &LIMIT.to_string()),
                        ]),
                )?;
                let items = data["Items"].as_array().ok_or(INVALID)?;
                let songs = items.iter().filter(|item| item["Type"] == "Audio");
                let songs = songs.map(media_track).collect::<Result<_, _>>()?;
                Ok((songs, cursor.advance(items, &data["TotalRecordCount"])?))
            }
            Login::Plex(account) if rating_key(id) => {
                let request = server
                    .client
                    .get(server.url(&format!("playlists/{id}/items")));
                account.pages(server, request, cursor)
            }
            _ => Err(UNAVAILABLE.into()),
        }
    }

    fn listed_playlists(&self) -> Result<Vec<Listed>, String> {
        let mut lists = Vec::new();
        let mut size = 0;
        let mut cursor = Cursor::default();
        let server = &self.server;
        loop {
            let data;
            let (items, total) = match &*self.login {
                Login::Local(_)
                | Login::Radio(_)
                | Login::WebDav { .. }
                | Login::Audiobookshelf(_) => {
                    return Err(UNAVAILABLE.into());
                }
                Login::Subsonic { .. } => {
                    data = self.subsonic_json("getPlaylists", &[])?;
                    (&data["playlists"]["playlist"], &Value::Null)
                }
                Login::MediaBrowser { headers, user } => {
                    data = json(
                        server
                            .client
                            .get(server.url("Items"))
                            .headers(headers.clone())
                            .query(&[
                                ("UserId", user.as_str()),
                                ("Recursive", "true"),
                                ("IncludeItemTypes", "Playlist"),
                                ("Fields", "ChildCount"),
                                ("StartIndex", &cursor.offset.to_string()),
                                ("Limit", &LIMIT.to_string()),
                            ]),
                    )?;
                    (&data["Items"], &data["TotalRecordCount"])
                }
                Login::Plex(account) => {
                    data = account.data(
                        server,
                        server
                            .client
                            .get(server.url("playlists?type=15&playlistType=audio"))
                            .header("X-Plex-Container-Start", cursor.offset.to_string())
                            .header("X-Plex-Container-Size", LIMIT.to_string()),
                    )?;
                    let container = &data["MediaContainer"];
                    if container["size"] != 0 && !container["Metadata"].is_array() {
                        return Err(INVALID.into());
                    }
                    (&container["Metadata"], &container["totalSize"])
                }
            };
            if items.is_null() && !matches!(&*self.login, Login::MediaBrowser { .. }) {
                break;
            }
            let items = items.as_array().ok_or(INVALID)?;
            if cursor.offset + items.len() > 10_000 {
                return Err("Server response too large.".into());
            }
            for item in items {
                let (id, name, tracks, cover, editable) = match &*self.login {
                    Login::Subsonic { auth, .. } => {
                        let foreign = matches!(auth, SubsonicAuth::Account { username, .. }
                            if item["owner"].as_str().is_some_and(|o| !o.is_empty() && o != username));
                        (
                            item_id(&item["id"])?,
                            &item["name"],
                            &item["songCount"],
                            item["coverArt"].as_str().map(str::to_owned),
                            item["readonly"] != true && !foreign,
                        )
                    }
                    Login::MediaBrowser { .. } => {
                        if item["Type"] != "Playlist"
                            || matches!(item["MediaType"].as_str(), Some("Video" | "Photo"))
                        {
                            continue;
                        }
                        let id = item_id(&item["Id"])?;
                        let cover = item["ImageTags"]["Primary"].is_string();
                        (
                            id.clone(),
                            &item["Name"],
                            &item["ChildCount"],
                            cover.then_some(id),
                            item["CanEdit"] != false && item["IsReadOnly"] != true,
                        )
                    }
                    Login::Plex(_) if item["playlistType"] == "audio" => (
                        item_id(&item["ratingKey"])?,
                        &item["title"],
                        &item["leafCount"],
                        None,
                        ordinary_audio(item),
                    ),
                    _ => continue,
                };
                path_id(&id)?;
                let name = required(name)?;
                size += id.len() + name.len();
                if size > MAX_BODY as usize {
                    return Err("Server response too large.".into());
                }
                lists.push(Listed {
                    id,
                    name: name.into(),
                    tracks: positive(tracks),
                    cover,
                    editable,
                });
            }
            if matches!(&*self.login, Login::Subsonic { .. }) || !cursor.advance(items, total)? {
                break;
            }
        }
        Ok(lists)
    }

    pub fn save_to_server(
        &self,
        scope: &str,
        track: &str,
        playlist: Option<&ServerPlaylist>,
        name: &str,
    ) -> Result<(), String> {
        if scope != self.cache_scope() || self.saved_track(scope, track).is_none() {
            return Err(UNAVAILABLE.into());
        }
        let name = name.trim();
        let id = if let Some(list) = playlist {
            if list.provider != scope || !name.is_empty() {
                return Err(UNAVAILABLE.into());
            }
            Some(path_id(&list.id)?)
        } else {
            if name.is_empty() || name.chars().any(char::is_control) {
                return Err("Enter a valid playlist name.".into());
            }
            None
        };
        let server = &self.server;
        match &*self.login {
            Login::Local(_) | Login::Radio(_) | Login::WebDav { .. } | Login::Audiobookshelf(_) => {
                return Err(UNAVAILABLE.into());
            }
            Login::Subsonic { .. } => {
                if let Some(id) = id {
                    self.subsonic_json(
                        "updatePlaylist",
                        &[("playlistId", id), ("songIdToAdd", track)],
                    )?;
                } else {
                    self.subsonic_json("createPlaylist", &[("name", name), ("songId", track)])?;
                }
            }
            Login::MediaBrowser { headers, user } => {
                let emby = headers.contains_key("x-emby-token");
                if let Some(id) = id {
                    if !media_browser_id(id) {
                        return Err(INVALID.into());
                    }
                    let request = server
                        .client
                        .post(server.url(&format!("Playlists/{id}/Items")))
                        .headers(headers.clone())
                        .query(&[("UserId", user.as_str()), ("Ids", track)]);
                    if emby {
                        if json(request)?["ItemAddedCount"] != 1 {
                            return Err(INVALID.into());
                        }
                    } else {
                        send(request)?;
                    }
                } else {
                    let request = server
                        .client
                        .post(server.url("Playlists"))
                        .headers(headers.clone());
                    let result = if emby {
                        json(request.query(&[
                            ("Name", name),
                            ("Ids", track),
                            ("MediaType", "Audio"),
                        ]))?
                    } else {
                        json(request.json(&json!({
                            "Name": name, "Ids": [track], "UserId": user,
                            "MediaType": "Audio", "IsPublic": false
                        })))?
                    };
                    item_id(&result["Id"])?;
                }
            }
            Login::Plex(account) => {
                if !rating_key(track) || path_id(&account.machine).is_err() {
                    return Err(UNAVAILABLE.into());
                }
                let request = if let Some(id) = id {
                    if !rating_key(id) {
                        return Err(INVALID.into());
                    }
                    // Appending to a smart playlist would replace its rules.
                    let data = account.data(
                        server,
                        server.client.get(server.url(&format!("playlists/{id}"))),
                    )?;
                    let item = &data["MediaContainer"]["Metadata"][0];
                    if !ordinary_audio(item) || item_id(&item["ratingKey"])? != id {
                        return Err(UNAVAILABLE.into());
                    }
                    server
                        .client
                        .put(server.url(&format!("playlists/{id}/items")))
                } else {
                    server.client.post(server.url("playlists")).query(&[
                        ("type", "audio"),
                        ("smart", "0"),
                        ("title", name),
                    ])
                };
                let uri = format!(
                    "server://{}/com.plexapp.plugins.library/library/metadata/{track}",
                    account.machine
                );
                checked(account.request(server, request.query(&[("uri", uri)]))?)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::mock;

    const JSON: &str = "application/json";

    #[test]
    fn subsonic_appends_without_replacing_or_replaying_failed_writes() {
        let ok = r#"{"subsonic-response":{"status":"ok"}}"#;
        let (base, worker) = mock(vec![
            (JSON, ok),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[
                {"id":"fixed","name":"Rules","readonly":true},{"id":"mix","name":"Mix"}]}}}"#,
            ),
            (JSON, ok),
            (JSON, r#"{"subsonic-response":{"status":"failed"}}"#),
            (JSON, ok),
        ]);
        let session = navidrome(&base, "sample").unwrap();
        let scope = session.cache_scope();
        let lists = session.server_playlists().unwrap();
        assert_eq!(lists.len(), 1);
        let list = &lists[0];
        assert_eq!(list.id, "mix");
        let mut other = list.clone();
        other.provider = "different".into();
        assert!(
            session
                .save_to_server(&scope, "1", Some(&other), "")
                .is_err()
        );
        assert!(session.save_to_server("foreign", "1", None, "A").is_err());
        assert!(
            session
                .save_to_server(&scope, "../song", Some(list), "")
                .is_err()
        );
        assert!(session.save_to_server(&scope, "1", None, " ").is_err());
        session.save_to_server(&scope, "7", Some(list), "").unwrap();
        assert!(session.save_to_server(&scope, "8", Some(list), "").is_err());
        session.save_to_server(&scope, "9", None, "R&B").unwrap();
        let requests = worker.join().unwrap();
        assert!(requests[1].starts_with("POST /media/rest/getPlaylists.view "));
        assert!(requests[2].starts_with("POST /media/rest/updatePlaylist.view "));
        assert!(requests[2].ends_with("&playlistId=mix&songIdToAdd=7"));
        assert!(requests[3].ends_with("&playlistId=mix&songIdToAdd=8"));
        assert!(requests[4].starts_with("POST /media/rest/createPlaylist.view "));
        assert!(requests[4].ends_with("&name=R%26B&songId=9"));
    }

    #[test]
    fn playlists_open_in_their_own_order_with_repeated_tracks() {
        use crate::browser::LibraryView::{Playlist, Playlists};
        let (base, worker) = mock(vec![
            (JSON, r#"{"subsonic-response":{"status":"ok"}}"#),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[
                {"id":"fixed","name":"Rules","readonly":true,"songCount":3,"coverArt":"pl-1"}]}}}"#,
            ),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","playlist":{"entry":[
                {"id":"2","title":"B"},{"id":"9","title":"Film","isVideo":true},
                {"id":"1","title":"A"},{"id":"2","title":"B"}]}}}"#,
            ),
        ]);
        let session = navidrome(&base, "sample").unwrap();
        let page = |view, parent: &str| {
            let page = session.catalog("0", view, parent, "", &mut Cursor::default());
            page.unwrap()
        };
        let (lists, _, _) = page(Playlists, "");
        assert_eq!((&*lists[0].title, &*lists[0].subtitle), ("Rules", "3"));
        assert_eq!(lists[0].cover_id.as_deref(), Some("pl-1"));
        let (_, tracks, more) = page(Playlist, "fixed");
        let titles: Vec<_> = tracks.iter().map(|t| &*t.title).collect();
        assert_eq!((titles, more), (vec!["B", "A", "B"], false));
        assert!(worker.join().unwrap()[2].contains("id=fixed"));

        // The same track starts both pages.
        let row = |n: usize| json!({"Id": "a1", "Name": "A", "Type": "Audio", "PlaylistItemId": n.to_string()});
        let pages = [0..LIMIT, LIMIT..LIMIT + 1].map(|range| {
            json!({"Items": range.map(row).collect::<Vec<_>>(), "TotalRecordCount": LIMIT + 1})
                .to_string()
        });
        let (base, worker) = mock(vec![(JSON, &pages[0]), (JSON, &pages[1])]);
        let session = Session {
            server: Server::new(&base).unwrap(),
            login: Arc::new(Login::MediaBrowser {
                headers: HeaderMap::new(),
                user: "abc".into(),
            }),
        };
        let tracks = session.collect("m", "b2", Playlists).unwrap();
        assert_eq!(tracks.len(), LIMIT + 1);
        let requests = worker.join().unwrap();
        assert!(requests[1].contains("/Playlists/b2/Items?UserId=abc"));
        assert!(requests[1].contains("StartIndex=200"));
    }

    #[test]
    fn jellyfin_and_emby_send_user_scoped_playlist_edits() {
        for emby in [false, true] {
            let (base, worker) = mock(vec![
                (
                    JSON,
                    r#"{"Items":[{"Id":"A","Type":"Playlist","Name":"No","CanEdit":false}],"TotalRecordCount":2}"#,
                ),
                (
                    JSON,
                    r#"{"Items":[{"Id":"B","Type":"Playlist","Name":"Mix"}],"TotalRecordCount":2}"#,
                ),
                (JSON, r#"{"Id":"B","ItemAddedCount":1}"#),
                (JSON, r#"{"Id":"C"}"#),
            ]);
            let mut headers = HeaderMap::new();
            if emby {
                headers.insert("X-Emby-Token", sensitive("dummy").unwrap());
            }
            let session = Session {
                server: Server::new(&base).unwrap(),
                login: Arc::new(Login::MediaBrowser {
                    headers,
                    user: "abc".into(),
                }),
            };
            let scope = session.cache_scope();
            let lists = session.server_playlists().unwrap();
            assert_eq!(lists.len(), 1);
            let list = &lists[0];
            assert_eq!(list.name, "Mix");
            session
                .save_to_server(&scope, "31", Some(list), "")
                .unwrap();
            session.save_to_server(&scope, "42", None, "R&B").unwrap();
            let requests = worker.join().unwrap();
            assert!(requests[0].contains("IncludeItemTypes=Playlist"));
            assert!(requests[1].contains("StartIndex=1"));
            assert!(requests[2].starts_with("POST /media/Playlists/B/Items?UserId=abc&Ids=31 "));
            if emby {
                assert!(
                    requests[3]
                        .starts_with("POST /media/Playlists?Name=R%26B&Ids=42&MediaType=Audio ")
                );
                assert!(requests.iter().all(|r| r.contains("x-emby-token: dummy")));
            } else {
                let body = requests[3].split_once("\r\n\r\n").unwrap().1;
                let data: Value = serde_json::from_str(body).unwrap();
                assert_eq!(data["Ids"], json!(["42"]));
                assert_eq!(data["IsPublic"], false);
                assert_eq!(data["Name"], "R&B");
            }
        }
    }
}
