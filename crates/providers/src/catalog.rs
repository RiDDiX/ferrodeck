use super::*;
use std::collections::{HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Debug)]
pub struct Library {
    pub id: String,
    pub name: String,
}

impl Library {
    pub(super) fn new(id: &Value, name: &Value) -> Result<Self, String> {
        let id = item_id(id)?;
        path_id(&id)?;
        let name = name
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&id)
            .to_owned();
        Ok(Self { id, name })
    }
}

fn item_id(id: &Value) -> Result<String, String> {
    match id.as_u64() {
        Some(n) => Ok(n.to_string()),
        None => Ok(required(id)?.into()),
    }
}

/// Each cursor belongs to one library and query.
#[derive(Clone, Default)]
pub struct Cursor {
    pub(super) offset: usize,
    pub(super) page: usize,
    seen: HashSet<u64>,
    directories: Vec<String>,
    pending: VecDeque<(&'static str, String)>,
    matched: HashSet<String>,
}

impl Cursor {
    // Count raw rows even if none are playable. Reject servers that ignore offsets.
    pub(super) fn advance(&mut self, items: &[Value], total: &Value) -> Result<bool, String> {
        let Some(first) = items.first() else {
            return Ok(false);
        };
        let mut key = DefaultHasher::new();
        first
            .get("id")
            .or_else(|| first.get("Id"))
            .or_else(|| first.get("ratingKey"))
            .unwrap_or(first)
            .hash(&mut key);
        let offset = self.offset.checked_add(items.len()).ok_or(INVALID)?;
        if !self.seen.insert(key.finish()) {
            return Err(INVALID.into());
        }
        self.offset = offset;
        self.page += 1;
        Ok(total
            .as_u64()
            .map_or(items.len() == LIMIT, |n| (offset as u64) < n))
    }
}

impl Session {
    pub fn libraries(&self) -> Result<Vec<Library>, String> {
        match &*self.login {
            Login::Audiobookshelf(account) => account.libraries(&self.server),
            Login::Plex(account) => account.libraries(&self.server),
            Login::MediaBrowser { headers, user } => {
                let url = if headers.contains_key("x-emby-token") {
                    self.server.url(&format!("Users/{}/Views", path_id(user)?))
                } else {
                    self.server.url("UserViews")
                };
                let views = json(
                    self.server
                        .client
                        .get(url)
                        .headers(headers.clone())
                        .query(&[("userId", user)]),
                )?;
                views["Items"]
                    .as_array()
                    .ok_or(INVALID)?
                    .iter()
                    .filter(|view| {
                        let kind = view["CollectionType"]
                            .as_str()
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        matches!(
                            kind.as_str(),
                            "" | "music" | "mixed" | "books" | "audiobooks" | "unknown"
                        )
                    })
                    .map(|view| Library::new(&view["Id"], &view["Name"]))
                    .collect()
            }
            Login::Navidrome(_) | Login::Airsonic { .. } => {
                let data = self.subsonic_json("getMusicFolders", &[])?;
                optional_items(&data["musicFolders"]["musicFolder"])?
                    .iter()
                    .map(|folder| Library::new(&folder["id"], &folder["name"]))
                    .collect()
            }
        }
    }

    /// Returns one server page and whether further results may be available.
    pub fn browse(
        &self,
        library_id: &str,
        query: &str,
        cursor: &mut Cursor,
    ) -> Result<(Vec<Track>, bool), String> {
        let id = path_id(library_id)?;
        let query = query.trim();
        match &*self.login {
            Login::Audiobookshelf(account) => account.browse(&self.server, id, query, cursor),
            Login::Plex(account) => account.browse(&self.server, id, query, cursor),
            Login::MediaBrowser { headers, user } => {
                let request = self
                    .server
                    .client
                    .get(self.server.url("Items"))
                    .headers(headers.clone())
                    .query(&[("userId", user)]);
                media_page(
                    request,
                    headers.contains_key("x-emby-token"),
                    id,
                    query,
                    cursor,
                )
            }
            Login::Airsonic { .. } if query.is_empty() => self.directory(id, cursor),
            Login::Navidrome(_) | Login::Airsonic { .. } => {
                let data = self.subsonic_json(
                    "search3",
                    &[
                        ("query", query),
                        ("musicFolderId", id),
                        ("artistCount", "0"),
                        ("albumCount", "0"),
                        ("songCount", &LIMIT.to_string()),
                        ("songOffset", &cursor.offset.to_string()),
                    ],
                )?;
                let items = optional_items(&data["searchResult3"]["song"])?;
                let tracks = items.iter().map(subsonic_track).collect::<Result<_, _>>()?;
                Ok((tracks, cursor.advance(items, &Value::Null)?))
            }
        }
    }

    // Classic Airsonic has no match-all search. Walk the selected folder in server order.
    fn directory(&self, id: &str, cursor: &mut Cursor) -> Result<(Vec<Track>, bool), String> {
        let data;
        let mut directories = Vec::new();
        let children = if let Some(directory) = cursor.directories.last() {
            data = self.subsonic_json("getMusicDirectory", &[("id", directory)])?;
            &data["directory"]["child"]
        } else {
            data = self.subsonic_json("getIndexes", &[("musicFolderId", id)])?;
            let indexes = &data["indexes"];
            for index in optional_items(&indexes["index"])? {
                for artist in optional_items(&index["artist"])? {
                    directories.push(item_id(&artist["id"])?);
                }
            }
            &indexes["child"]
        };
        let mut tracks = Vec::new();
        for child in optional_items(children)? {
            if child["isDir"] == true {
                directories.push(item_id(&child["id"])?);
            } else if child["isVideo"] != true {
                tracks.push(subsonic_track(child)?);
            }
        }
        cursor.directories.pop();
        for dir in directories.into_iter().rev() {
            let mut key = DefaultHasher::new();
            dir.hash(&mut key);
            if cursor.seen.insert(key.finish()) {
                cursor.directories.push(dir);
            }
        }
        Ok((tracks, !cursor.directories.is_empty()))
    }
}

fn optional_items(value: &Value) -> Result<&[Value], String> {
    match value {
        Value::Null => Ok(&[]),
        Value::Array(items) => Ok(items),
        _ => Err(INVALID.into()),
    }
}

// A search for audio alone ignores artist and album names. Expand matching
// containers in batches and deduplicate tracks found through multiple fields.
fn media_page(
    mut request: RequestBuilder,
    emby: bool,
    library: &str,
    query: &str,
    cursor: &mut Cursor,
) -> Result<(Vec<Track>, bool), String> {
    let (field, value) = cursor
        .pending
        .front()
        .map(|(key, value)| (*key, value.as_str()))
        .unwrap_or(("searchTerm", query));
    let search = field == "searchTerm" && !query.is_empty();
    let types = if search {
        "Audio,MusicAlbum,MusicArtist"
    } else {
        "Audio"
    };
    if field != "parentId" {
        request = request.query(&[("parentId", library)]);
    }
    if !value.is_empty() {
        request = request.query(&[(field, value)]);
    }
    let data = json(request.query(&[
        ("recursive", "true"),
        ("includeItemTypes", types),
        ("fields", "Genres,MediaStreams"),
        ("limit", &LIMIT.to_string()),
        ("startIndex", &cursor.offset.to_string()),
        ("sortBy", "SortName"),
        ("sortOrder", "Ascending"),
    ]))?;
    let items = data["Items"].as_array().ok_or(INVALID)?;
    let mut tracks = Vec::new();
    let mut albums = Vec::new();
    let mut artists = Vec::new();
    for item in items {
        match item["Type"].as_str() {
            Some("MusicAlbum") if search => albums.push(path_id(required(&item["Id"])?)?),
            Some("MusicArtist") if search => artists.push(path_id(required(&item["Id"])?)?),
            Some("Audio") | None => tracks.push(media_track(item)?),
            _ => {}
        }
    }
    let more = cursor.advance(items, &data["TotalRecordCount"])?;
    if query.is_empty() {
        return Ok((tracks, more));
    }
    if !more {
        cursor.pending.pop_front();
        cursor.offset = 0;
        cursor.seen.clear();
    } else if cursor.pending.is_empty() {
        cursor.pending.push_back(("searchTerm", query.to_owned()));
    }
    let (size, album_field) = if emby {
        (1, "parentId")
    } else {
        (25, "albumIds")
    };
    for (field, ids) in [(album_field, albums), ("artistIds", artists)] {
        for batch in ids.chunks(size) {
            cursor.pending.push_back((field, batch.join(",")));
        }
    }
    tracks.retain(|t| cursor.matched.insert(t.id.clone()));
    Ok((tracks, !cursor.pending.is_empty()))
}

fn media_track(item: &Value) -> Result<Track, String> {
    let id = required(&item["Id"])?;
    let audio = item["MediaStreams"]
        .as_array()
        .and_then(|streams| streams.iter().find(|s| s["Type"] == "Audio"))
        .unwrap_or(&Value::Null);
    let cover = if item["ImageTags"]["Primary"].is_string() {
        Some(id)
    } else {
        item["AlbumId"].as_str()
    };
    Ok(Track {
        id: id.into(),
        title: required(&item["Name"])?.into(),
        album: item["Album"].as_str().unwrap_or_default().into(),
        artist: names(&item["Artists"])
            .or_else(|| names(&item["ArtistItems"]))
            .unwrap_or_else(|| item["AlbumArtist"].as_str().unwrap_or_default().into()),
        cover_id: cover.map(str::to_owned),
        number: positive(&item["IndexNumber"]),
        year: positive(&item["ProductionYear"]),
        genre: names(&item["Genres"]).or_else(|| names(&item["GenreItems"])),
        bit_depth: positive(&audio["BitDepth"]),
        bitrate_kbps: positive(&audio["BitRate"])
            .map(|v| v / 1000)
            .filter(|v| *v > 0),
    })
}

fn subsonic_track(item: &Value) -> Result<Track, String> {
    Ok(Track {
        id: item_id(&item["id"])?,
        title: required(&item["title"])?.into(),
        artist: item["displayArtist"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| names(&item["artists"]))
            .unwrap_or_else(|| item["artist"].as_str().unwrap_or_default().into()),
        album: item["album"].as_str().unwrap_or_default().into(),
        cover_id: item["coverArt"].as_str().map(str::to_owned),
        number: positive(&item["track"]),
        year: positive(&item["year"]),
        genre: names(&item["genres"]).or_else(|| item["genre"].as_str().map(str::to_owned)),
        bit_depth: positive(&item["bitDepth"]),
        bitrate_kbps: positive(&item["bitRate"]),
    })
}
