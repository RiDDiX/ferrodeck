use super::*;
use crate::browser::{LibraryItem, LibraryView};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as GENRE};
use std::collections::{HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Debug)]
pub struct Library {
    pub id: String,
    pub name: String,
    pub is_music: bool,
}

impl Library {
    pub(super) fn new(id: &Value, name: &Value, is_music: bool) -> Result<Self, String> {
        let id = item_id(id)?;
        path_id(&id)?;
        let name = name
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&id)
            .to_owned();
        Ok(Self { id, name, is_music })
    }
}

pub(super) fn item_id(id: &Value) -> Result<String, String> {
    match id.as_u64() {
        Some(n) => Ok(n.to_string()),
        None => Ok(required(id)?.into()),
    }
}

pub(super) type Page = (Vec<LibraryItem>, Vec<Track>, bool);

/// Each cursor belongs to one library and query.
#[derive(Clone, Default)]
pub struct Cursor {
    pub(super) offset: usize,
    pub(super) page: usize,
    seen: HashSet<u64>,
    pub(super) directories: Vec<String>,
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
        // A playlist may hold a track more than once.
        first
            .get("PlaylistItemId")
            .or_else(|| first.get("playlistItemID"))
            .or_else(|| first.get("id"))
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
    pub(super) fn catalog(
        &self,
        library: &str,
        view: LibraryView,
        parent: &str,
        query: &str,
        cursor: &mut Cursor,
    ) -> Result<Page, String> {
        match view {
            LibraryView::Playlists => return Ok((self.playlists()?, Vec::new(), false)),
            LibraryView::Relatives => return self.relatives(parent),
            LibraryView::Playlist => {
                let (tracks, more) = self.playlist_tracks(parent, cursor)?;
                return Ok((Vec::new(), tracks, more));
            }
            _ => {}
        }
        match &*self.login {
            Login::Plex(account) => {
                account.page(&self.server, library, view, parent, query, cursor)
            }
            Login::MediaBrowser { headers, user } => {
                let emby = headers.contains_key("x-emby-token");
                let path = match view {
                    LibraryView::Artists => "Artists/AlbumArtists",
                    LibraryView::Genres if emby => "MusicGenres",
                    LibraryView::Genres => "Genres",
                    _ => "Items",
                };
                let mut request = self
                    .server
                    .client
                    .get(self.server.url(path))
                    .headers(headers.clone())
                    .query(&[("userId", user)]);
                if !query.is_empty() {
                    request = request.query(&[("searchTerm", query)]);
                }
                let mut folder = library;
                let mut sort = "SortName";
                let mut order = "Ascending";
                // Servers note plays only for tracks. Their albums follow from that.
                let played = matches!(view, LibraryView::Recent | LibraryView::Frequent);
                match view {
                    LibraryView::Artists
                    | LibraryView::Genres
                    | LibraryView::Playlists
                    | LibraryView::Playlist
                    | LibraryView::Relatives => {}
                    LibraryView::Newest | LibraryView::Random => {
                        request = request.query(&[("includeItemTypes", "MusicAlbum")]);
                        (sort, order) = if view == LibraryView::Random {
                            ("Random", order)
                        } else {
                            ("DateCreated", "Descending")
                        };
                    }
                    LibraryView::Recent | LibraryView::Frequent => {
                        request = request
                            .query(&[("includeItemTypes", "Audio"), ("filters", "IsPlayed")]);
                        sort = if view == LibraryView::Recent {
                            "DatePlayed"
                        } else {
                            "PlayCount"
                        };
                        order = "Descending";
                    }
                    LibraryView::Genre => {
                        request = request
                            .query(&[("includeItemTypes", "MusicAlbum"), ("genreIds", parent)]);
                    }
                    LibraryView::Favorites => {
                        request = request.query(&[
                            ("includeItemTypes", "Audio"),
                            ("filters", "IsFavorite"),
                            ("fields", "Genres,MediaStreams"),
                        ]);
                    }
                    LibraryView::Albums => {
                        request = request.query(&[("includeItemTypes", "MusicAlbum")]);
                        if !parent.is_empty() {
                            let field = if emby { "artistIds" } else { "albumArtistIds" };
                            request = request.query(&[(field, parent)]);
                        }
                    }
                    LibraryView::Tracks => {
                        sort = "ParentIndexNumber,IndexNumber";
                        request = request.query(&[
                            ("includeItemTypes", "Audio"),
                            ("fields", "Genres,MediaStreams"),
                        ]);
                        if emby {
                            folder = parent;
                        } else {
                            request = request.query(&[("albumIds", parent)]);
                        }
                    }
                }
                let data = json(request.query(&[
                    ("parentId", folder),
                    ("recursive", "true"),
                    ("limit", &LIMIT.to_string()),
                    ("startIndex", &cursor.offset.to_string()),
                    ("sortBy", sort),
                    ("sortOrder", order),
                ]))?;
                let rows = data["Items"].as_array().ok_or(INVALID)?;
                let mut items = Vec::new();
                let mut tracks = Vec::new();
                for row in rows {
                    if view.is_tracks() {
                        tracks.push(media_track(row)?);
                    } else if played {
                        let Some(id) = row["AlbumId"].as_str() else {
                            continue;
                        };
                        if cursor.matched.insert(path_id(id)?.to_owned()) {
                            items.push(LibraryItem {
                                id: id.into(),
                                title: row["Album"].as_str().unwrap_or_default().into(),
                                subtitle: row["AlbumArtist"].as_str().unwrap_or_default().into(),
                                cover_id: row["AlbumPrimaryImageTag"]
                                    .is_string()
                                    .then(|| id.into()),
                                library_index: 0,
                            });
                        }
                    } else {
                        let id = path_id(required(&row["Id"])?)?;
                        items.push(LibraryItem {
                            id: id.into(),
                            title: required(&row["Name"])?.into(),
                            subtitle: row["AlbumArtist"]
                                .as_str()
                                .map(str::to_owned)
                                .or_else(|| names(&row["Artists"]))
                                .unwrap_or_default(),
                            cover_id: row["ImageTags"]["Primary"].is_string().then(|| id.into()),
                            library_index: 0,
                        });
                    }
                }
                let more = cursor.advance(rows, &data["TotalRecordCount"])?;
                Ok((items, tracks, more && view != LibraryView::Random))
            }
            Login::Subsonic { .. } => self.subsonic_catalog(library, view, parent, query, cursor),
            Login::Local(files) => files.catalog(view, parent, query),
            Login::WebDav { .. } | Login::Audiobookshelf(_) | Login::Radio(_) => {
                Err(INVALID.into())
            }
        }
    }

    fn subsonic_catalog(
        &self,
        library: &str,
        view: LibraryView,
        parent: &str,
        query: &str,
        cursor: &mut Cursor,
    ) -> Result<Page, String> {
        let mut items = Vec::new();
        let mut tracks = Vec::new();
        let mut more = false;
        match view {
            LibraryView::Artists if query.is_empty() => {
                // An empty search3 is unsorted. getArtists has no paging, so allow large
                // libraries in one response.
                let data =
                    self.subsonic_limited("getArtists", &[("musicFolderId", library)], 8 << 20)?;
                for index in optional_items(&data["artists"]["index"])? {
                    for artist in optional_items(&index["artist"])? {
                        items.push(subsonic_item(artist)?);
                    }
                }
            }
            // getArtist is account-wide, so albums from the artist's other folders show too.
            // Filtering the folder's album list instead costs one request per 200 albums.
            LibraryView::Albums if !parent.is_empty() => {
                let data = self.subsonic_json("getArtist", &[("id", parent)])?;
                items = optional_items(&data["artist"]["album"])?
                    .iter()
                    .map(subsonic_item)
                    .collect::<Result<_, _>>()?;
            }
            LibraryView::Artists | LibraryView::Albums if !query.is_empty() => {
                let (kind, count, offset, other) = if view == LibraryView::Artists {
                    ("artist", "artistCount", "artistOffset", "albumCount")
                } else {
                    ("album", "albumCount", "albumOffset", "artistCount")
                };
                let data = self.subsonic_json(
                    "search3",
                    &[
                        ("query", query),
                        ("musicFolderId", library),
                        (count, &LIMIT.to_string()),
                        (offset, &cursor.offset.to_string()),
                        (other, "0"),
                        ("songCount", "0"),
                    ],
                )?;
                let rows = optional_items(&data["searchResult3"][kind])?;
                items = rows.iter().map(subsonic_item).collect::<Result<_, _>>()?;
                more = cursor.advance(rows, &Value::Null)?;
            }
            LibraryView::Genres => {
                let data = self.subsonic_json("getGenres", &[])?;
                for genre in optional_items(&data["genres"]["genre"])? {
                    if let Some(name) = genre["value"].as_str().filter(|s| !s.trim().is_empty())
                        && genre["albumCount"] != 0
                    {
                        items.push(LibraryItem {
                            id: GENRE.encode(name),
                            title: name.into(),
                            subtitle: String::new(),
                            cover_id: None,
                            library_index: 0,
                        });
                    }
                }
                items.sort_by_cached_key(|item| item.title.to_lowercase());
            }
            LibraryView::Favorites => {
                let data = self.subsonic_json("getStarred2", &[("musicFolderId", library)])?;
                tracks = optional_items(&data["starred2"]["song"])?
                    .iter()
                    .map(subsonic_track)
                    .collect::<Result<_, _>>()?;
            }
            LibraryView::Tracks => {
                let data = self.subsonic_json("getAlbum", &[("id", parent)])?;
                let mut songs: Vec<_> = optional_items(&data["album"]["song"])?.iter().collect();
                songs.sort_by_key(|s| (positive(&s["discNumber"]), positive(&s["track"])));
                for song in songs {
                    tracks.push(subsonic_track(song)?);
                }
            }
            // The other views are lists of albums.
            _ => {
                let order = match view {
                    LibraryView::Newest => "newest",
                    LibraryView::Recent => "recent",
                    LibraryView::Frequent => "frequent",
                    LibraryView::Random => "random",
                    LibraryView::Genre => "byGenre",
                    _ => "alphabeticalByName",
                };
                let (size, offset) = (LIMIT.to_string(), cursor.offset.to_string());
                let mut args = vec![
                    ("type", order),
                    ("musicFolderId", library),
                    ("size", &size),
                    ("offset", &offset),
                ];
                let genre;
                if view == LibraryView::Genre {
                    genre = genre_name(parent)?;
                    args.push(("genre", &genre));
                }
                let data = self.subsonic_json("getAlbumList2", &args)?;
                let rows = optional_items(&data["albumList2"]["album"])?;
                items = rows.iter().map(subsonic_item).collect::<Result<_, _>>()?;
                more = cursor.advance(rows, &Value::Null)? && view != LibraryView::Random;
            }
        }
        Ok((items, tracks, more))
    }

    pub fn libraries(&self) -> Result<Vec<Library>, String> {
        match &*self.login {
            Login::Local(_) => Ok(vec![Library {
                id: "music".into(),
                name: "This device".into(),
                is_music: true,
            }]),
            Login::Radio(_) => Ok(vec![Library {
                id: "radio".into(),
                name: "Radio".into(),
                is_music: false,
            }]),
            Login::WebDav { .. } => self.dav_libraries(),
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
                    .filter_map(|view| {
                        let kind = view["CollectionType"]
                            .as_str()
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        let is_music = match kind.as_str() {
                            "" | "music" | "mixed" | "unknown" => true,
                            "books" | "audiobooks" => false,
                            _ => return None,
                        };
                        Some(Library::new(&view["Id"], &view["Name"], is_music))
                    })
                    .collect()
            }
            Login::Subsonic { .. } => {
                let data = self.subsonic_json("getMusicFolders", &[])?;
                optional_items(&data["musicFolders"]["musicFolder"])?
                    .iter()
                    .map(|folder| Library::new(&folder["id"], &folder["name"], true))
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
            Login::Local(files) => Ok(files.browse(query, cursor)),
            Login::Radio(stations) => stations.browse(query, cursor),
            Login::WebDav { .. } => self.dav_page(id, query, cursor),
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
            Login::Subsonic {
                service: "Airsonic",
                ..
            } if query.is_empty() => self.directory(id, cursor),
            Login::Subsonic { .. } => {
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

// Subsonic knows genres by name. IDs of parents may only hold simple characters.
pub(super) fn genre_name(id: &str) -> Result<String, String> {
    String::from_utf8(GENRE.decode(id).map_err(|_| INVALID)?).map_err(|_| INVALID.into())
}

pub(super) fn optional_items(value: &Value) -> Result<&[Value], String> {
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

pub(super) fn media_track(item: &Value) -> Result<Track, String> {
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
        length: (item["RunTimeTicks"].as_u64()).and_then(|t| u32::try_from(t / 10_000_000).ok()),
        gain: Gain {
            track: decibels(&item["NormalizationGain"]),
            album: decibels(&item["AlbumNormalizationGain"]),
            ..Gain::default()
        },
        favorite: item["UserData"]["IsFavorite"] == true,
    })
}

pub(super) fn subsonic_track(item: &Value) -> Result<Track, String> {
    let gain = &item["replayGain"];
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
        length: positive(&item["duration"]),
        gain: Gain {
            track: decibels(&gain["trackGain"]),
            track_peak: decibels(&gain["trackPeak"]),
            album: decibels(&gain["albumGain"]),
            album_peak: decibels(&gain["albumPeak"]),
        },
        favorite: item["starred"].is_string(),
    })
}

fn subsonic_item(item: &Value) -> Result<LibraryItem, String> {
    let id = item_id(&item["id"])?;
    path_id(&id)?;
    Ok(LibraryItem {
        id,
        title: required(&item["name"])?.into(),
        subtitle: item["artist"].as_str().unwrap_or_default().into(),
        cover_id: item["coverArt"].as_str().map(str::to_owned),
        library_index: 0,
    })
}
