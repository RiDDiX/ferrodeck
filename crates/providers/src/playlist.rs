//! Provider-owned playlists are separate from the local mixed-source store.
use super::*;
use crate::catalog::item_id;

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

fn numeric(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|c| c.is_ascii_digit())
}

pub fn playlist_service<'a>(scope: &'a str, id: &str) -> &'a str {
    let Some((service, _)) = scope.split_once('-') else {
        return "";
    };
    match service {
        "Plex" if numeric(id) => service,
        "Navidrome" | "Airsonic" | "OpenSubsonic" | "Jellyfin" | "Emby" => service,
        _ => "",
    }
}

impl Session {
    pub fn server_playlists(&self) -> Result<Vec<ServerPlaylist>, String> {
        let scope = self.cache_scope();
        let mut lists = Vec::new();
        let mut size = 0;
        let mut cursor = Cursor::default();
        let server = &self.server;
        loop {
            let data;
            let (items, total) = match &*self.login {
                Login::WebDav { .. } | Login::Audiobookshelf(_) => return Err(UNAVAILABLE.into()),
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
                                ("EnableImages", "false"),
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
                            .get(server.url("playlists?type=15&playlistType=audio&smart=0"))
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
                let (id, name) = match &*self.login {
                    Login::Subsonic { auth, .. } => {
                        if item["readonly"] == true
                            || matches!(auth, SubsonicAuth::Account { username, .. }
                            if item["owner"].as_str().is_some_and(|o| !o.is_empty() && o != username))
                        {
                            continue;
                        }
                        (item_id(&item["id"])?, &item["name"])
                    }
                    Login::MediaBrowser { .. } => {
                        if item["Type"] != "Playlist"
                            || item["CanEdit"] == false
                            || item["IsReadOnly"] == true
                            || matches!(item["MediaType"].as_str(), Some("Video" | "Photo"))
                        {
                            continue;
                        }
                        (item_id(&item["Id"])?, &item["Name"])
                    }
                    Login::Plex(_) if ordinary_audio(item) => {
                        (item_id(&item["ratingKey"])?, &item["title"])
                    }
                    _ => continue,
                };
                path_id(&id)?;
                let name = required(name)?;
                size += scope.len() + id.len() + name.len();
                if size > MAX_BODY as usize {
                    return Err("Server response too large.".into());
                }
                lists.push(ServerPlaylist {
                    provider: scope.clone(),
                    id,
                    name: name.into(),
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
            Login::WebDav { .. } | Login::Audiobookshelf(_) => return Err(UNAVAILABLE.into()),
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
                if !numeric(track) || path_id(&account.machine).is_err() {
                    return Err(UNAVAILABLE.into());
                }
                let request = if let Some(id) = id {
                    if !numeric(id) {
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
                checked(account.write(request.query(&[("uri", uri)]))?)?;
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
