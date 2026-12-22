//! Music files on this device, browsed like a server.
use super::*;
use crate::browser::{LibraryItem, LibraryView};
use crate::catalog::Page;
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as ID};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Mutex, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

/// Shown instead of the artist for albums with several of them.
const VARIOUS: &str = "Various Artists";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalTrack {
    pub path: String,
    /// Size and time of the last change tell whether the tags are still right.
    pub size: u64,
    pub modified: u64,
    pub added: u64,
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub genre: String,
    pub disc: u32,
    pub number: u32,
    pub year: u32,
    /// The artist that the album belongs to, even without a tag for it.
    #[serde(skip)]
    owner: String,
    #[serde(skip)]
    mark: Mark,
}

/// What the user did with a file. It outlives the entry of the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mark {
    pub plays: u32,
    pub played: u64,
    pub favorite: bool,
}

pub type Marks = HashMap<String, Mark>;

pub struct Local {
    /// Sorted by title.
    tracks: RwLock<Arc<Vec<LocalTrack>>>,
    /// By path, and whether they changed.
    marks: Mutex<(Marks, bool)>,
    /// Reads the picture of a file as an image of at most this size.
    cover: fn(&Path, u32) -> Option<Vec<u8>>,
}

pub fn local_id(path: &str) -> String {
    ID.encode(path)
}

pub fn local_path(id: &str) -> Option<String> {
    String::from_utf8(ID.decode(id).ok()?).ok()
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs())
}

/// The folder of a file, on any system.
fn folder(path: &str) -> &str {
    path.rfind(['/', '\\']).map_or("", |end| &path[..end])
}

fn genres(track: &LocalTrack) -> impl Iterator<Item = &str> {
    (track.genre.split([';', ',', '\0']))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Albums of one name in one folder belong together.
fn find_owners(tracks: &mut [LocalTrack]) {
    let mut artists: HashMap<(String, String), Option<String>> = HashMap::new();
    for track in tracks.iter().filter(|t| t.album_artist.is_empty()) {
        artists
            .entry((folder(&track.path).into(), track.album.clone()))
            .and_modify(|known| {
                if known.as_ref().is_some_and(|k| *k != track.artist) {
                    *known = None;
                }
            })
            .or_insert_with(|| Some(track.artist.clone()));
    }
    for track in tracks {
        let album = (folder(&track.path).to_owned(), track.album.clone());
        track.owner = match artists.get(&album) {
            _ if !track.album_artist.is_empty() => track.album_artist.clone(),
            Some(None) if !track.album.is_empty() => VARIOUS.into(),
            _ => track.artist.clone(),
        };
    }
}

impl Local {
    pub fn new(cover: fn(&Path, u32) -> Option<Vec<u8>>) -> Self {
        Self {
            tracks: RwLock::default(),
            marks: Mutex::default(),
            cover,
        }
    }

    pub fn tracks(&self) -> Arc<Vec<LocalTrack>> {
        self.tracks.read().unwrap().clone()
    }

    /// Replace the list after a scan.
    pub fn set(&self, mut tracks: Vec<LocalTrack>) {
        find_owners(&mut tracks);
        tracks.sort_by_cached_key(|t| (t.title.to_lowercase(), t.path.clone()));
        let marks = self.marks.lock().unwrap();
        for track in &mut tracks {
            track.mark = marks.0.get(&track.path).copied().unwrap_or_default();
        }
        *self.tracks.write().unwrap() = Arc::new(tracks);
    }

    /// Plays and favorites from the last launch.
    pub fn mark(&self, marks: Marks) {
        *self.marks.lock().unwrap() = (marks, false);
    }

    /// Plays and favorites, if they changed since the last call.
    pub fn changed_marks(&self) -> Option<Marks> {
        let mut marks = self.marks.lock().unwrap();
        std::mem::take(&mut marks.1).then(|| marks.0.clone())
    }

    fn change(&self, id: &str, change: impl FnOnce(&mut Mark)) -> Result<(), String> {
        let path = local_path(id).ok_or(INVALID)?;
        let mut marks = self.marks.lock().unwrap();
        let mut tracks = self.tracks.write().unwrap();
        let index = tracks.iter().position(|t| t.path == path);
        let index = index.ok_or("This action is unavailable.")?;
        let mark = marks.0.entry(path).or_default();
        change(mark);
        Arc::make_mut(&mut tracks)[index].mark = *mark;
        marks.1 = true;
        Ok(())
    }

    /// Whether the user likes a file of the library.
    pub fn favorite(&self, path: &str) -> Option<bool> {
        let tracks = self.tracks();
        (tracks.iter().find(|t| t.path == path)).map(|t| t.mark.favorite)
    }

    pub(super) fn heard(&self, id: &str) -> Result<(), String> {
        self.change(id, |mark| {
            mark.plays += 1;
            mark.played = now();
        })
    }

    pub(super) fn set_favorite(&self, id: &str, favorite: bool) -> Result<(), String> {
        self.change(id, |mark| mark.favorite = favorite)
    }

    pub(super) fn picture(&self, id: &str, size: u32) -> Result<Vec<u8>, String> {
        let path = local_path(id).ok_or(INVALID)?;
        (self.cover)(Path::new(&path), size).ok_or_else(|| "No supported media received.".into())
    }

    pub(super) fn browse(&self, query: &str, cursor: &mut Cursor) -> (Vec<Track>, bool) {
        let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        let tracks = self.tracks();
        let matches = |t: &&LocalTrack| {
            let text = || {
                let fields = [&t.title, &t.artist, &t.album, &t.owner];
                fields.map(|s| s.to_lowercase()).join("\n")
            };
            words.is_empty() || {
                let text = text();
                words.iter().all(|word| text.contains(word))
            }
        };
        let mut found = tracks.iter().filter(matches).skip(cursor.offset);
        let page: Vec<_> = found.by_ref().take(LIMIT).map(track).collect();
        cursor.offset += page.len();
        (page, found.next().is_some())
    }

    /// Artists that share the most genres with this one.
    pub(super) fn relatives(&self, id: &str) -> Result<Vec<LibraryItem>, String> {
        let owner = local_path(id).ok_or(INVALID)?;
        let tracks = self.tracks();
        let own: HashSet<_> = (tracks.iter().filter(|t| t.owner == owner))
            .flat_map(genres)
            .collect();
        let mut others: HashMap<&str, (HashSet<&str>, &str)> = HashMap::new();
        for track in tracks
            .iter()
            .filter(|t| t.owner != owner && !t.owner.is_empty())
        {
            for genre in genres(track).filter(|genre| own.contains(genre)) {
                let other = others
                    .entry(&track.owner)
                    .or_insert((HashSet::new(), &track.path));
                other.0.insert(genre);
            }
        }
        let mut others: Vec<_> = others.into_iter().collect();
        others.sort_by_key(|(name, (shared, _))| {
            (std::cmp::Reverse(shared.len()), name.to_lowercase())
        });
        let items = others
            .into_iter()
            .take(50)
            .map(|(name, (_, path))| LibraryItem {
                id: ID.encode(name),
                title: name.into(),
                subtitle: String::new(),
                cover_id: Some(local_id(path)),
                library_index: 0,
            });
        Ok(items.collect())
    }

    pub(super) fn top_songs(&self, id: &str) -> Result<Vec<Track>, String> {
        let owner = local_path(id).ok_or(INVALID)?;
        let tracks = self.tracks();
        let mut own: Vec<_> = tracks.iter().filter(|t| t.owner == owner).collect();
        own.sort_by_key(|t| (std::cmp::Reverse(t.mark.plays), &t.path));
        Ok(own.into_iter().take(50).map(track).collect())
    }

    /// Tracks of the same genre, or of the same artist without one.
    pub(super) fn similar(&self, id: &str) -> Vec<Track> {
        let tracks = self.tracks();
        let path = local_path(id).unwrap_or_default();
        let Some(this) = tracks.iter().find(|t| t.path == path) else {
            return Vec::new();
        };
        let wanted: Vec<_> = genres(this).collect();
        let mut found: Vec<_> = tracks
            .iter()
            .filter(|t| {
                if wanted.is_empty() {
                    t.owner == this.owner
                } else {
                    genres(t).any(|genre| wanted.contains(&genre))
                }
            })
            .collect();
        fastrand::shuffle(&mut found);
        found.into_iter().take(50).map(track).collect()
    }

    pub(super) fn mix(&self, mix: &Mix) -> Result<Vec<Track>, String> {
        let tracks = self.tracks();
        let genre = local_path(&mix.genre).ok_or(INVALID)?;
        let mut found: Vec<_> = tracks
            .iter()
            .filter(|t| {
                (genre.is_empty() || genres(t).any(|g| g == genre))
                    && mix.covers(Some(t.year).filter(|&y| y > 0))
                    && (!mix.favorites || t.mark.favorite)
            })
            .collect();
        match mix.order {
            MixOrder::Random => fastrand::shuffle(&mut found),
            MixOrder::Newest => found.sort_by_key(|t| std::cmp::Reverse(t.added)),
            MixOrder::Frequent => {
                found.retain(|t| t.mark.plays > 0);
                found.sort_by_key(|t| std::cmp::Reverse(t.mark.plays));
            }
            MixOrder::Recent => {
                found.retain(|t| t.mark.played > 0);
                found.sort_by_key(|t| std::cmp::Reverse(t.mark.played));
            }
        }
        Ok(found.into_iter().take(mix.count).map(track).collect())
    }

    pub(super) fn catalog(
        &self,
        view: LibraryView,
        parent: &str,
        query: &str,
    ) -> Result<Page, String> {
        let tracks = self.tracks();
        let query = query.to_lowercase();
        let parent = local_path(parent).ok_or(INVALID)?;
        let named = |name: &str| name.to_lowercase().contains(&query);
        let item = |id: &str, title: &str, subtitle: &str, cover: Option<&str>| LibraryItem {
            id: ID.encode(id),
            title: title.into(),
            subtitle: subtitle.into(),
            cover_id: cover.map(local_id),
            library_index: 0,
        };
        let mut items = Vec::new();
        match view {
            LibraryView::Favorites => {
                let found = tracks
                    .iter()
                    .filter(|t| t.mark.favorite)
                    .map(track)
                    .collect();
                return Ok((items, found, false));
            }
            LibraryView::Tracks => {
                let mut found: Vec<_> = tracks.iter().filter(|t| album_id(t) == parent).collect();
                found.sort_by_key(|t| (t.disc, t.number, &t.path));
                return Ok((items, found.into_iter().map(track).collect(), false));
            }
            LibraryView::Artists | LibraryView::Genres => {
                let mut names: HashMap<&str, Option<&str>> = HashMap::new();
                for track in tracks.iter() {
                    if view == LibraryView::Genres {
                        names.extend(genres(track).map(|genre| (genre, None)));
                    } else if named(&track.owner) && !track.owner.is_empty() {
                        names.entry(&track.owner).or_insert(Some(&track.path));
                    }
                }
                items = (names.iter())
                    .map(|(name, cover)| item(name, name, "", *cover))
                    .collect();
                items.sort_by_cached_key(|i| i.title.to_lowercase());
            }
            _ => {
                struct Album<'a> {
                    first: &'a LocalTrack,
                    added: u64,
                    played: u64,
                    plays: u32,
                }
                let mut albums: HashMap<String, Album> = HashMap::new();
                let wanted = tracks.iter().filter(|t| {
                    !t.album.is_empty()
                        && match view {
                            LibraryView::Genre => genres(t).any(|genre| genre == parent),
                            _ if !parent.is_empty() => t.owner == parent || t.artist == parent,
                            _ => named(&t.album) || named(&t.owner),
                        }
                });
                for track in wanted {
                    let album = albums.entry(album_id(track)).or_insert(Album {
                        first: track,
                        added: 0,
                        played: 0,
                        plays: 0,
                    });
                    album.added = album.added.max(track.added);
                    album.played = album.played.max(track.mark.played);
                    album.plays = album.plays.saturating_add(track.mark.plays);
                }
                let mut albums: Vec<_> = albums.into_iter().collect();
                albums.sort_by_cached_key(|(_, a)| {
                    let year = if view == LibraryView::Albums && !parent.is_empty() {
                        a.first.year
                    } else {
                        0
                    };
                    (year, a.first.album.to_lowercase(), &a.first.owner)
                });
                match view {
                    LibraryView::Newest => albums.sort_by_key(|(_, a)| std::cmp::Reverse(a.added)),
                    LibraryView::Recent => {
                        albums.retain(|(_, a)| a.played > 0);
                        albums.sort_by_key(|(_, a)| std::cmp::Reverse(a.played));
                    }
                    LibraryView::Frequent => {
                        albums.retain(|(_, a)| a.plays > 0);
                        albums.sort_by_key(|(_, a)| std::cmp::Reverse(a.plays));
                    }
                    LibraryView::Random => fastrand::shuffle(&mut albums),
                    _ => {}
                }
                for (id, Album { first, .. }) in &albums {
                    let year = (first.year > 0).then(|| first.year.to_string());
                    let subtitle = [Some(&first.owner), year.as_ref()];
                    let subtitle: Vec<_> = (subtitle.into_iter().flatten())
                        .filter(|s| !s.is_empty())
                        .map(String::as_str)
                        .collect();
                    items.push(item(
                        id,
                        &first.album,
                        &subtitle.join(" · "),
                        Some(&first.path),
                    ));
                }
            }
        }
        Ok((items, Vec::new(), false))
    }
}

fn album_id(track: &LocalTrack) -> String {
    format!("{}\n{}", track.owner, track.album)
}

fn track(track: &LocalTrack) -> Track {
    Track {
        id: local_id(&track.path),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        cover_id: Some(local_id(&track.path)),
        number: Some(track.number).filter(|&n| n > 0),
        year: Some(track.year).filter(|&n| n > 0),
        genre: Some(track.genre.clone()).filter(|s| !s.is_empty()),
        favorite: track.mark.favorite,
        ..Track::default()
    }
}

impl Session {
    pub fn local(files: Arc<Local>) -> Self {
        // Nothing is ever sent, but every session has a client.
        let client = Client::builder().tls_built_in_root_certs(false).build();
        Self {
            server: Server {
                client: client.unwrap_or_default(),
                base: Url::parse("http://127.0.0.1/").expect("fixed address"),
            },
            login: Arc::new(Login::Local(files)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{Browser, Source};

    fn file(path: &str, artist: &str, album: &str, number: u32) -> LocalTrack {
        LocalTrack {
            path: path.into(),
            title: path.rsplit('/').next().unwrap().into(),
            artist: artist.into(),
            album: album.into(),
            number,
            ..LocalTrack::default()
        }
    }

    #[test]
    fn files_are_browsed_by_artist_album_genre_and_plays() {
        use LibraryView::*;
        let local = Arc::new(Local::new(|_, _| Some(vec![1, 2])));
        let mut files = vec![
            file("/m/sky/b", "Vega", "Sky", 1),
            file("/m/sky/a", "Vega", "Sky", 2),
            file("/m/mix/x", "Aries", "Mix", 1),
            file("/m/mix/y", "Bos", "Mix", 2),
            file("/m/loose", "", "", 0),
        ];
        files[0].genre = "Jazz; Soul".into();
        files[2].genre = "Jazz".into();
        files[3].added = 9;
        local.set(files.clone());
        let session = Session::local(local.clone());
        assert_eq!(session.cache_scope(), "");
        let mut browser = Browser::default();
        browser.add(Source::connect("Local", session.clone()).unwrap());
        let library = browser.libraries().remove(0);
        let mut page = |view, parent: &str, query: &str| {
            let mut search = browser
                .catalog(Some(library.clone()), view, parent, query, false)
                .unwrap();
            let (hits, _) = search.fetch_batch().unwrap();
            let titles: Vec<_> = (search.items.iter())
                .map(|i| (i.title.clone(), i.subtitle.clone(), i.id.clone()))
                .collect();
            browser.accept(search, &hits).unwrap();
            (titles, hits)
        };
        let names = |items: &[(String, String, String)]| {
            items.iter().map(|i| i.0.clone()).collect::<Vec<_>>()
        };
        let (artists, _) = page(Artists, "", "");
        assert_eq!(names(&artists), [VARIOUS, "Vega"]);
        let (albums, _) = page(Albums, &artists[1].2, "");
        assert_eq!(albums[0].1, "Vega");
        let (_, tracks) = page(Tracks, &albums[0].2, "");
        assert_eq!([&tracks[0].1.title, &tracks[1].1.title], ["b", "a"]);
        assert_eq!(local_path(&tracks[0].1.id).unwrap(), "/m/sky/b");
        assert_eq!(names(&page(Newest, "", "").0), ["Mix", "Sky"]);
        assert_eq!(names(&page(Albums, "", "mix").0), ["Mix"]);
        assert_eq!(page(Tracks, "", "vega SKY").1.len(), 2);
        assert_eq!(page(Tracks, "", "").1.len(), 5);
        let (genres, _) = page(Genres, "", "");
        assert_eq!(names(&genres), ["Jazz", "Soul"]);
        assert_eq!(names(&page(Genre, &genres[0].2, "").0), ["Mix", "Sky"]);

        assert!(page(Frequent, "", "").0.is_empty());
        let id = local_id("/m/sky/a");
        session.report(&id, Play::Heard(0), 30., 60.).unwrap();
        session.set_favorite(&id, true).unwrap();
        assert!(session.set_favorite(&local_id("/gone"), true).is_err());
        assert_eq!(names(&page(Frequent, "", "").0), ["Sky"]);
        // Another scan reads the tags again and keeps what the user did.
        files.pop();
        assert_eq!(local.changed_marks().unwrap().len(), 1);
        assert!(local.changed_marks().is_none());
        local.set(files);
        assert_eq!(local.favorite("/m/sky/a"), Some(true));
        assert_eq!(local.favorite("/m/loose"), None);
        assert_eq!(page(Favorites, "", "").1[0].1.title, "a");
        assert_eq!(names(&page(Recent, "", "").0), ["Sky"]);
        let mix = |genre: &str, order, from| {
            let rules = Mix {
                genre: ID.encode(genre),
                order,
                from,
                count: 50,
                ..Mix::default()
            };
            let found = session.mix(&rules).unwrap();
            found.into_iter().map(|t| t.title).collect::<Vec<_>>()
        };
        assert_eq!(mix("Soul", MixOrder::Random, 0), ["b"]);
        assert_eq!(mix("", MixOrder::Newest, 0)[0], "y");
        assert_eq!(mix("", MixOrder::Newest, 1990), [""; 0]);
        assert_eq!(session.similar(&local_id("/m/sky/b")).unwrap().len(), 1);
        assert_eq!(session.thumbnail(&id, 88).unwrap(), [1, 2]);
    }
}
