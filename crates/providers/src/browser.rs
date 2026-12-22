//! Shared library discovery and paging for desktop and mobile.
use crate::{Cursor, Library, Session, Track, catalog::Page};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, Weak};

// Browsed tracks to keep for matching imported playlists.
const RETAINED: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaLibrary {
    pub provider: String,
    pub service: String,
    pub id: String,
    pub name: String,
    pub is_music: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryView {
    Artists,
    Albums,
    Tracks,
    /// Albums in another order than their names.
    Newest,
    Recent,
    Frequent,
    Random,
    Genres,
    /// Albums of the genre given as the parent.
    Genre,
    /// Favorite tracks.
    Favorites,
    /// Playlists that the account can see, and the tracks of the one given as the parent.
    Playlists,
    Playlist,
    /// Artists like the one given as the parent.
    Relatives,
}

impl LibraryView {
    pub fn is_tracks(self) -> bool {
        matches!(self, Self::Tracks | Self::Favorites | Self::Playlist)
    }
}

#[derive(Clone, Debug)]
pub struct LibraryItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub cover_id: Option<String>,
    /// Index in Browser::libraries, including non-music libraries.
    pub library_index: u32,
}

pub struct Source {
    pub name: &'static str,
    pub session: Session,
    pub scope: String,
    libraries: Vec<Library>,
    pub label: String,
    pub tracks: BTreeMap<String, Track>,
    queued: BTreeMap<String, Track>,
}

impl Source {
    pub fn matches_scope(&self, scope: &str) -> bool {
        self.scope == scope || self.session.legacy_scope(scope)
    }

    pub fn connect_servers(
        name: &'static str,
        sessions: Vec<Session>,
    ) -> Result<Vec<Self>, String> {
        let mut sources = Vec::new();
        let mut failure = None;
        for session in sessions {
            match Self::connect(name, session) {
                Ok(source) => sources.push(source),
                Err(error) => failure = Some(error),
            }
        }
        if sources.is_empty() {
            return Err(failure.unwrap_or_else(|| crate::INVALID.into()));
        }
        Ok(sources)
    }

    pub fn connect(name: &'static str, session: Session) -> Result<Self, String> {
        Self::reconnect(name, session.clone()).inspect_err(|_| {
            let _ = session.logout();
        })
    }

    /// A failure leaves a saved sign-in valid for another attempt.
    pub fn reconnect(name: &'static str, session: Session) -> Result<Self, String> {
        let libraries = session.libraries()?;
        if libraries.is_empty() {
            return Err("No playable tracks found.".into());
        }
        Ok(Self {
            name,
            scope: session.cache_scope(),
            label: String::new(),
            session,
            libraries,
            tracks: BTreeMap::new(),
            queued: BTreeMap::new(),
        })
    }

    pub fn track(&self, id: &str) -> Option<&Track> {
        self.tracks.get(id).or_else(|| self.queued.get(id))
    }

    pub fn known(&self) -> impl Iterator<Item = &Track> {
        self.tracks.values().chain(self.queued.values())
    }

    pub fn libraries(&self) -> impl Iterator<Item = MediaLibrary> + '_ {
        self.libraries.iter().map(|lib| MediaLibrary {
            provider: self.scope.clone(),
            service: self.name.into(),
            id: lib.id.clone(),
            name: if self.label.is_empty() {
                lib.name.clone()
            } else {
                format!("{} · {}", lib.name, self.label)
            },
            is_music: lib.is_music,
        })
    }
}

#[derive(Default)]
pub struct Browser {
    sources: Vec<Source>,
    playing_catalog: bool,
    search: Option<Search>,
    active: Arc<()>,
    generation: u64,
    pool: Arc<(Mutex<Pool>, Condvar)>,
}

pub type Hits = Vec<(String, Track)>;

#[derive(Clone)]
struct Job {
    session: Session,
    library: MediaLibrary,
    index: u32,
    cursor: Cursor,
    turns: u8,
}

impl Job {
    fn read(&mut self, view: LibraryView, parent: &str, query: &str) -> Result<Page, String> {
        if view == LibraryView::Tracks && parent.is_empty() {
            self.session
                .browse(&self.library.id, query, &mut self.cursor)
                .map(|(tracks, more)| (Vec::new(), tracks, more))
        } else {
            self.session
                .catalog(&self.library.id, view, parent, query, &mut self.cursor)
        }
    }
}

// Obsolete requests keep their slot until their blocking HTTP call returns.
#[derive(Default)]
struct Pool {
    busy: Vec<String>,
    ready: VecDeque<(Job, Result<Page, String>)>,
}

pub struct Search {
    token: Weak<()>,
    id: u64,
    pool: Arc<(Mutex<Pool>, Condvar)>,
    selection: Option<MediaLibrary>,
    query: String,
    view: LibraryView,
    parent: String,
    pub items: Vec<LibraryItem>,
    waiting: VecDeque<Job>,
    running: usize,
    received: usize,
    pending: VecDeque<Job>,
}

impl Browser {
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    pub fn libraries(&self) -> Vec<MediaLibrary> {
        self.sources.iter().flat_map(Source::libraries).collect()
    }

    pub fn session(&self, selection: &MediaLibrary) -> Result<Session, String> {
        self.sources
            .iter()
            .find(|s| s.scope == selection.provider && s.libraries().any(|l| l == *selection))
            .map(|s| s.session.clone())
            .ok_or_else(|| crate::INVALID.into())
    }

    pub fn set_catalog_queue(&mut self, playing: bool) {
        self.playing_catalog = playing;
        for source in &mut self.sources {
            source.queued.clear();
        }
    }

    // Move the playing list only when leaving it, so Load more can still extend it.
    fn clear_tracks(&mut self) {
        if self.sources.iter().map(|s| s.tracks.len()).sum::<usize>() <= RETAINED {
            return;
        }
        for source in &mut self.sources {
            if self.playing_catalog {
                source.queued = std::mem::take(&mut source.tracks);
            } else {
                source.tracks.clear();
            }
        }
        self.playing_catalog = false;
    }

    fn invalidate(&mut self) {
        self.active = Arc::default();
        self.generation = self.generation.wrapping_add(1);
        self.pool.0.lock().unwrap().ready.clear();
        self.pool.1.notify_all();
    }

    pub fn reset(&mut self) {
        self.clear_tracks();
        self.invalidate();
        self.search = None;
    }

    pub fn add(&mut self, source: Source) {
        self.reset();
        self.sources.retain(|s| s.scope != source.scope);
        let name = source.name;
        self.sources.push(source);
        self.label_servers(name);
    }

    fn label_servers(&mut self, name: &str) {
        if name == "Plex" {
            return;
        }
        let multiple = self
            .sources
            .iter()
            .filter(|s| s.name == name)
            .nth(1)
            .is_some();
        for source in self.sources.iter_mut().filter(|s| s.name == name) {
            source.label = if multiple {
                let base = &source.session.server.base;
                let mut host = base.host_str().unwrap_or_default().to_owned();
                if let Some(port) = base.port() {
                    host.push_str(&format!(":{port}"));
                }
                format!("{} · {}", host, &source.scope[source.scope.len() - 6..])
            } else {
                String::new()
            };
        }
    }

    pub fn remove(&mut self, name_or_scope: &str) -> Vec<Source> {
        let removed: Vec<_> = self
            .sources
            .extract_if(.., |s| s.name == name_or_scope || s.scope == name_or_scope)
            .collect();
        if let Some(first) = removed.first() {
            self.reset();
            self.label_servers(first.name);
        }
        removed
    }

    pub fn disconnect(&mut self) -> Vec<Source> {
        self.reset();
        std::mem::take(&mut self.sources)
    }

    // Snapshot the sessions so the network never holds the playback lock.
    pub fn refresh(&mut self) -> impl FnOnce() -> Discovery + use<> {
        self.invalidate();
        let token = Arc::downgrade(&self.active);
        let sessions: Vec<_> = self.sources.iter().map(|s| s.session.clone()).collect();
        move || {
            let libraries = sessions
                .into_iter()
                .map(|session| {
                    if token.strong_count() == 0 {
                        return Err("Cancelled".into());
                    }
                    session.libraries()
                })
                .collect();
            Discovery { token, libraries }
        }
    }

    pub fn apply(&mut self, discovery: Discovery) -> Result<(), String> {
        if !discovery.token.ptr_eq(&Arc::downgrade(&self.active)) {
            return Err("Cancelled".into());
        }
        // Keep the last known libraries of offline servers, and update the rest.
        if discovery.libraries.iter().all(Result::is_err)
            && let Some(Err(error)) = discovery.libraries.first()
        {
            return Err(error.clone());
        }
        self.reset();
        for (source, result) in self.sources.iter_mut().zip(discovery.libraries) {
            if let Ok(libraries) = result {
                source.libraries = libraries;
            }
        }
        Ok(())
    }

    pub fn catalog(
        &mut self,
        selection: Option<MediaLibrary>,
        view: LibraryView,
        parent: &str,
        query: &str,
        more: bool,
    ) -> Result<Search, String> {
        let query = query.trim();
        if !parent.is_empty() {
            crate::path_id(parent)?;
            if !query.is_empty()
                || !matches!(
                    view,
                    LibraryView::Albums
                        | LibraryView::Tracks
                        | LibraryView::Relatives
                        | LibraryView::Genre
                        | LibraryView::Playlist
                )
                || !selection.as_ref().is_some_and(|l| l.is_music)
            {
                return Err(crate::INVALID.into());
            }
        }
        let pending = if more {
            let mut pending = self
                .search
                .as_ref()
                .filter(|s| {
                    !s.continuing()
                        && !s.pending.is_empty()
                        && s.selection == selection
                        && s.query == query
                        && s.view == view
                        && s.parent == parent
                })
                .ok_or(crate::INVALID)?
                .pending
                .clone();
            for job in &mut pending {
                job.turns = 0;
            }
            pending
        } else {
            let mut pending = VecDeque::new();
            let libraries = self.sources.iter().flat_map(|source| {
                source
                    .libraries()
                    .map(move |library| (&source.session, library))
            });
            for (index, (session, library)) in libraries.enumerate() {
                if (library.is_music || view == LibraryView::Tracks)
                    && match &selection {
                        Some(selection) => *selection == library,
                        // Only a search in the radio itself goes to the directory.
                        None => !session.is_live(),
                    }
                {
                    pending.push_back(Job {
                        session: session.clone(),
                        library,
                        index: index as u32,
                        cursor: Cursor::default(),
                        turns: 0,
                    });
                }
            }
            if selection.is_some() && pending.is_empty() {
                return Err(crate::INVALID.into());
            }
            self.search = None;
            self.clear_tracks();
            pending
        };
        self.invalidate();
        Ok(Search {
            token: Arc::downgrade(&self.active),
            id: self.generation,
            pool: self.pool.clone(),
            selection,
            query: query.into(),
            view,
            parent: parent.into(),
            items: Vec::new(),
            waiting: pending,
            running: 0,
            received: 0,
            pending: VecDeque::new(),
        })
    }

    pub fn resume(&mut self, id: u64) -> Result<Search, String> {
        if self
            .search
            .as_ref()
            .is_some_and(|s| s.id == id && s.is_active() && s.continuing())
        {
            let mut search = self.search.take().unwrap();
            self.generation = self.generation.wrapping_add(1);
            search.id = self.generation;
            return Ok(search);
        }
        Err("Cancelled".into())
    }

    pub fn accept(&mut self, search: Search, hits: &Hits) -> Result<bool, String> {
        if !search.token.ptr_eq(&Arc::downgrade(&self.active)) {
            return Err("Cancelled".into());
        }
        // Only accept IDs supplied by the current search.
        for (scope, track) in hits {
            let source = self
                .sources
                .iter_mut()
                .find(|s| s.scope == *scope)
                .ok_or(crate::INVALID)?;
            source.tracks.insert(track.id.clone(), track.clone());
        }
        let more = search.continuing() || !search.pending.is_empty();
        self.search = Some(search);
        Ok(more)
    }
}

pub struct Discovery {
    token: Weak<()>,
    libraries: Vec<Result<Vec<Library>, String>>,
}

impl Search {
    pub fn is_active(&self) -> bool {
        self.token.strong_count() > 0
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    fn continuing(&self) -> bool {
        self.running > 0 || !self.waiting.is_empty()
    }

    fn next_page(&mut self) -> Result<(Job, Result<Page, String>), String> {
        let (lock, wake) = &*self.pool;
        let mut pool = lock.lock().unwrap();
        loop {
            if !self.is_active() {
                return Err("Cancelled".into());
            }
            if let Some(page) = pool.ready.pop_front() {
                self.running -= 1;
                return Ok(page);
            }
            let Some(available) = self
                .waiting
                .iter()
                .position(|j| pool.busy.len() < 3 && !pool.busy.contains(&j.library.provider))
            else {
                pool = wake.wait(pool).unwrap();
                continue;
            };
            let mut job = self.waiting.remove(available).unwrap();
            pool.busy.push(job.library.provider.clone());
            // Folders on the same server share the caller's I/O thread.
            if self.running == 0
                && self
                    .waiting
                    .iter()
                    .all(|other| other.library.provider == job.library.provider)
            {
                drop(pool);
                let result = job.read(self.view, &self.parent, &self.query);
                lock.lock()
                    .unwrap()
                    .busy
                    .retain(|s| s != &job.library.provider);
                wake.notify_all();
                return Ok((job, result));
            }
            let shared = self.pool.clone();
            let token = self.token.clone();
            let (view, parent, query) = (self.view, self.parent.clone(), self.query.clone());
            let worker = std::thread::Builder::new().spawn(move || {
                let result = job.read(view, &parent, &query);
                let mut pool = shared.0.lock().unwrap();
                pool.busy.retain(|s| s != &job.library.provider);
                if token.strong_count() > 0 {
                    pool.ready.push_back((job, result));
                }
                shared.1.notify_all();
            });
            if let Err(error) = worker {
                pool.busy.pop();
                return Err(error.to_string());
            }
            self.running += 1;
        }
    }

    // Return the first usable rows without holding them behind slower sources.
    pub fn fetch_batch(&mut self) -> Result<(Hits, bool), String> {
        if !self.is_active() {
            return Err("Cancelled".into());
        }
        let mut hits = vec![];
        let mut failure = None;
        let mut progress = self.received > 0;
        while self.continuing() {
            let (mut job, result) = self.next_page()?;
            if !self.is_active() {
                return Err("Cancelled".into());
            }
            let (mut items, tracks, more) = match result {
                Ok(page) => page,
                Err(error) => {
                    failure.get_or_insert(error);
                    self.pending.push_back(job);
                    continue;
                }
            };
            progress = true;
            for item in &mut items {
                item.library_index = job.index;
            }
            let count = tracks.len() + items.len();
            self.received += count;
            self.items.extend(items);
            hits.extend(
                tracks
                    .into_iter()
                    .map(|t| (job.library.provider.clone(), t)),
            );
            if more {
                // Yield sparse scans (e.g. unmatched books) to Load more after four raw pages.
                job.turns += 1;
                let fill = if self.view.is_tracks() {
                    self.received < crate::LIMIT
                } else {
                    count == 0
                };
                if fill && job.turns < 4 {
                    self.waiting.push_back(job);
                } else {
                    self.pending.push_back(job);
                }
            }
            if self.query.is_empty() && self.view.is_tracks() && self.received >= crate::LIMIT {
                self.waiting.append(&mut self.pending);
                std::mem::swap(&mut self.waiting, &mut self.pending);
            }
            if count > 0 {
                break;
            }
        }
        if !progress && let Some(error) = failure {
            return Err(error);
        }
        Ok((hits, self.continuing()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{airsonic, navidrome, tests::mock};
    use serde_json::json;

    impl Browser {
        fn request(
            &mut self,
            selection: Option<MediaLibrary>,
            query: &str,
            more: bool,
        ) -> Result<Search, String> {
            self.catalog(selection, LibraryView::Tracks, "", query, more)
        }
    }

    impl Search {
        fn fetch(&mut self) -> Result<Hits, String> {
            let mut hits = vec![];
            loop {
                let (batch, more) = self.fetch_batch()?;
                hits.extend(batch);
                if !more {
                    self.items.sort_by_key(|item| item.library_index);
                    return Ok(hits);
                }
            }
        }
    }

    const JSON: &str = "application/json";
    const OK: &str = r#"{"subsonic-response":{"status":"ok"}}"#;
    const FOLDERS: &str = r#"{"subsonic-response":{"status":"ok","musicFolders":{"musicFolder":[{"id":7,"name":"Music"}]}}}"#;
    const SONG: &str = r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":201,"title":"Gruß"}]}}}"#;

    #[test]
    fn fast_sources_finish_first_and_cancelled_requests_keep_their_slots() {
        use std::{sync::mpsc, time::Duration};
        const TIMEOUT: Duration = Duration::from_secs(10);
        let mut browser = Browser::default();
        let mut workers = vec![];
        let mut releases = vec![];
        let (started, requests) = mpsc::channel();
        for i in 0..4 {
            let started = started.clone();
            let (release, wait) = mpsc::channel();
            releases.push(release);
            let mut replies = vec![(JSON, OK), (JSON, FOLDERS), (JSON, SONG)];
            if i == 2 {
                replies.push((JSON, SONG));
            }
            let (base, worker) = crate::tests::mock_with(replies, move |request| {
                if request >= 2 {
                    started.send(i).unwrap();
                    wait.recv_timeout(TIMEOUT).unwrap();
                }
            });
            browser
                .add(Source::connect("Navidrome", navidrome(&base, "fixture").unwrap()).unwrap());
            workers.push(worker);
        }
        let libs = browser.libraries();
        let fetch = |mut search: Search| {
            std::thread::spawn(move || {
                let (hits, auto) = search.fetch_batch().unwrap();
                assert!(auto);
                (search, hits)
            })
        };
        let first = fetch(browser.request(None, "song", false).unwrap());
        let mut initial = [(); 3].map(|_| requests.recv_timeout(TIMEOUT).unwrap());
        initial.sort();
        assert_eq!(initial, [0, 1, 2]);
        assert_eq!(browser.pool.0.lock().unwrap().busy.len(), 3);
        releases[2].send(()).unwrap();
        let (search, hits) = first.join().unwrap();
        let id = search.id();
        assert_eq!(hits[0].0, libs[2].provider);
        assert!(browser.accept(search, &hits).unwrap());
        assert!(browser.request(None, "song", true).is_err());
        let second = fetch(browser.resume(id).unwrap());
        assert_eq!(requests.recv_timeout(TIMEOUT).unwrap(), 3);
        releases[3].send(()).unwrap();
        let (search, hits) = second.join().unwrap();
        let next = search.id();
        assert_eq!(hits[0].0, libs[3].provider);
        assert!(browser.accept(search, &hits).unwrap());
        assert!(browser.resume(id).is_err());

        // The two old requests are still in flight. Only one new source can run.
        let fresh = fetch(browser.request(None, "new", false).unwrap());
        assert!(browser.resume(next).is_err());
        assert_eq!(requests.recv_timeout(TIMEOUT).unwrap(), 2);
        assert_eq!(browser.pool.0.lock().unwrap().busy.len(), 3);
        releases[2].send(()).unwrap();
        let (mut search, hits) = fresh.join().unwrap();
        browser.reset();
        assert!(search.fetch_batch().is_err());
        assert!(browser.accept(search, &hits).is_err());
        for release in releases.iter().take(2) {
            release.send(()).unwrap();
        }
        for worker in workers {
            worker.join().unwrap();
        }
    }

    #[test]
    fn sparse_books_yield_to_manual_paging_even_when_another_source_fails() {
        let login = r#"{"user":{"accessToken":"fixture","refreshToken":"fixture"}}"#;
        let libraries = r#"{"libraries":[{"id":"abc","mediaType":"book","name":"Books"}]}"#;
        let pages: Vec<_> = (0..5)
            .map(|i| {
                json!({"results":[{
            "id":i.to_string(),"media":{"numAudioFiles":1,"numTracks":1,
            "metadata":{"title":format!("Book {i}")}}
        }],"total":5})
                .to_string()
            })
            .collect();
        let mut replies = vec![(JSON, login), (JSON, libraries)];
        replies.extend(pages.iter().map(|j| (JSON, j.as_str())));
        let (base, books) = mock(replies);
        let (other, retry) = mock(vec![
            (JSON, OK),
            (JSON, FOLDERS),
            (JSON, "invalid"),
            (JSON, OK),
        ]);
        let mut browser = Browser::default();
        let session = crate::audiobookshelf(&base, "test", "fixture").unwrap();
        browser.add(Source::connect("Audiobookshelf", session).unwrap());
        browser.add(Source::connect("Navidrome", navidrome(&other, "fixture").unwrap()).unwrap());
        let mut first = browser.request(None, "Book 4", false).unwrap();
        let (hits, auto) = first.fetch_batch().unwrap();
        assert!(hits.is_empty() && !auto);
        let id = first.id();
        assert!(browser.accept(first, &hits).unwrap());
        assert!(browser.resume(id).is_err());
        let mut next = browser.request(None, "Book 4", true).unwrap();
        let hits = next.fetch().unwrap();
        assert_eq!(hits[0].1.title, "Book 4");
        assert!(!browser.accept(next, &hits).unwrap());
        let calls = books.join().unwrap();
        for (i, request) in calls[2..].iter().enumerate() {
            assert!(request.contains(&format!("page={i} ")));
        }
        assert!(retry.join().unwrap()[3].contains("songOffset=0"));
    }

    #[test]
    fn manual_paging_visits_unread_folders_before_resuming_full_ones() {
        let folders = r#"{"subsonic-response":{"status":"ok","musicFolders":{"musicFolder":[{"id":7,"name":"Music"},{"id":8,"name":"Live"}]}}}"#;
        let songs: Vec<_> = (1..=crate::LIMIT)
            .map(|id| json!({"id":id,"title":"Track"}))
            .collect();
        let first =
            json!({"subsonic-response":{"status":"ok","searchResult3":{"song":songs}}}).to_string();
        let (base, worker) = mock(vec![
            (JSON, OK),
            (JSON, folders),
            (JSON, &first),
            (JSON, SONG),
            (JSON, OK),
        ]);
        let mut browser = Browser::default();
        browser.add(Source::connect("Navidrome", navidrome(&base, "fixture").unwrap()).unwrap());
        let mut search = browser.request(None, "", false).unwrap();
        let (hits, auto) = search.fetch_batch().unwrap();
        assert_eq!(hits.len(), crate::LIMIT);
        assert!(!auto);
        assert!(browser.accept(search, &hits).unwrap());
        let mut next = browser.request(None, "", true).unwrap();
        let hits = next.fetch().unwrap();
        assert_eq!(hits.len(), 1);
        assert!(!browser.accept(next, &hits).unwrap());
        assert!(browser.request(None, "", true).is_err());
        let calls = worker.join().unwrap();
        assert!(calls[2].contains("musicFolderId=7"));
        assert!(calls[3].contains("musicFolderId=8"));
        assert!(calls[4].contains("musicFolderId=7") && calls[4].contains("songOffset=200"));
    }

    #[test]
    fn connecting_and_refreshing_keep_working_servers_and_disconnect_all_of_them() {
        let renamed = FOLDERS.replace("Music", "Jazz");
        let (one, a) = mock(vec![(JSON, OK), (JSON, FOLDERS), (JSON, "invalid")]);
        let (two, b) = mock(vec![(JSON, OK), (JSON, FOLDERS), (JSON, &renamed)]);
        let (empty, c) = mock(vec![(JSON, OK), (JSON, OK)]);
        let sessions = [one, empty, two].map(|server| navidrome(&server, "fixture").unwrap());
        let mut browser = Browser::default();
        for source in Source::connect_servers("Navidrome", sessions.into()).unwrap() {
            browser.add(source);
        }
        let original = browser.libraries();
        assert_eq!(original.len(), 2);
        let refresh = browser.refresh()();
        browser.apply(refresh).unwrap();
        let current = browser.libraries();
        assert_eq!(current[0], original[0]);
        assert!(current[1].name.starts_with("Jazz · 127.0.0.1:"));
        assert!(browser.session(&original[1]).is_err());
        assert_ne!(original[0].name, original[1].name);
        assert!(browser.session(&current[1]).is_ok());
        assert_eq!(browser.remove(&current[0].provider).len(), 1);
        assert_eq!(browser.libraries()[0].name, "Jazz");
        assert_eq!(browser.remove("Navidrome").len(), 1);
        assert!(browser.libraries().is_empty());
        for worker in [a, b, c] {
            worker.join().unwrap();
        }
    }

    #[test]
    fn music_pages_keep_the_library_view_and_parent_together() {
        use LibraryView::*;
        for emby in [false, true] {
            let (base, worker) = mock(vec![
                (
                    JSON,
                    r#"{"Items":[{"Id":"e","Name":"Books","CollectionType":"books"},{"Id":"a","Name":"Music","CollectionType":"music"}]}"#,
                ),
                (
                    JSON,
                    r#"{"Items":[{"Id":"b","Name":"Vega","ImageTags":{"Primary":"art"}}]}"#,
                ),
                (
                    JSON,
                    r#"{"Items":[{"Id":"c","Name":"Sky","AlbumArtist":"Vega"}],"TotalRecordCount":2}"#,
                ),
                (
                    JSON,
                    r#"{"Items":[{"Id":"d","Name":"Sea"}],"TotalRecordCount":2}"#,
                ),
                (
                    JSON,
                    r#"{"Items":[{"Type":"Audio","Name":"Blue","Id":"123","IndexNumber":1}]}"#,
                ),
                (
                    JSON,
                    r#"{"Items":[{"Id":"c","Name":"Sky","AlbumArtist":"Vega"}]}"#,
                ),
            ]);
            let mut headers = crate::HeaderMap::new();
            if emby {
                headers.insert("X-Emby-Token", crate::sensitive("fixture").unwrap());
            }
            let session = Session {
                server: crate::Server::new(&base).unwrap(),
                login: Arc::new(crate::Login::MediaBrowser {
                    headers,
                    user: "abc".into(),
                }),
            };
            let mut browser = Browser::default();
            browser.add(Source::connect(if emby { "Emby" } else { "Jellyfin" }, session).unwrap());
            let mut libraries = browser.libraries();
            let books = libraries.remove(0);
            let lib = libraries.remove(0);
            assert!(lib.is_music && !books.is_music);
            assert!(browser.catalog(Some(books), Albums, "", "", false).is_err());
            let mut artists = browser
                .catalog(None, Artists, "", "  Vega  ", false)
                .unwrap();
            assert!(artists.fetch().unwrap().is_empty());
            assert_eq!(artists.items.len(), 1);
            assert_eq!(artists.items[0].library_index, 1);
            assert_eq!(artists.items[0].cover_id.as_deref(), Some("b"));
            assert!(browser.catalog(None, Albums, "b", "", false).is_err());
            assert!(
                browser
                    .catalog(Some(lib.clone()), Albums, "b", "Vega", false)
                    .is_err()
            );
            let mut albums = browser
                .catalog(Some(lib.clone()), Albums, "b", "", false)
                .unwrap();
            let hits = albums.fetch().unwrap();
            assert_eq!(albums.items[0].subtitle, "Vega");
            assert!(browser.accept(albums, &hits).unwrap());
            assert!(
                browser
                    .catalog(Some(lib.clone()), Albums, "", "", true)
                    .is_err()
            );
            assert!(
                browser
                    .catalog(Some(lib.clone()), Tracks, "b", "", true)
                    .is_err()
            );
            let mut next = browser
                .catalog(Some(lib.clone()), Albums, "b", "", true)
                .unwrap();
            let hits = next.fetch().unwrap();
            assert_eq!(next.items[0].title, "Sea");
            assert!(!browser.accept(next, &hits).unwrap());
            assert!(browser.sources()[0].tracks.is_empty());
            let mut tracks = browser
                .catalog(Some(lib.clone()), Tracks, "c", "", false)
                .unwrap();
            let hits = tracks.fetch().unwrap();
            assert!(!browser.accept(tracks, &hits).unwrap());
            assert_eq!(browser.sources()[0].tracks["123"].title, "Blue");
            let mut albums = browser
                .catalog(Some(lib), Albums, "", "Sky", false)
                .unwrap();
            assert!(albums.fetch().unwrap().is_empty());
            assert_eq!(albums.items[0].title, "Sky");
            let requests = worker.join().unwrap();
            assert!(requests[1].starts_with("GET /media/Artists/AlbumArtists?"));
            assert!(requests[1].contains("searchTerm=Vega"));
            assert!(requests[1].contains("parentId=a"));
            assert!(!requests[2].contains("searchTerm"));
            assert!(requests[2].contains("parentId=a"));
            assert!(requests[2].contains(if emby {
                "artistIds=b"
            } else {
                "albumArtistIds=b"
            }));
            assert!(requests[3].contains("startIndex=1"));
            assert!(requests[4].contains(if emby { "parentId=c" } else { "albumIds=c" }));
            assert!(requests[4].contains("sortBy=ParentIndexNumber%2CIndexNumber"));
            assert!(requests[5].contains("includeItemTypes=MusicAlbum"));
            assert!(requests[5].contains("searchTerm=Sky"));
        }
    }

    #[test]
    fn subsonic_artists_load_in_one_large_page_and_albums_come_from_the_artist() {
        use LibraryView::*;
        let folders = r#"{"subsonic-response":{"status":"ok","musicFolders":{"musicFolder":[{"id":7,"name":"Music"},{"id":8,"name":"Live"}]}}}"#;
        // getArtists has no paging. A large library must not hit the 2 MiB default limit.
        let mut list: Vec<_> = (3..50_000)
            .map(|id| json!({"id":id,"name":"Somebody with a long artist name"}))
            .collect();
        list.insert(0, json!({"id":2,"name":"Vega"}));
        let artists =
            json!({"subsonic-response":{"status":"ok","artists":{"index":[{"artist":list}]}}})
                .to_string();
        assert!(artists.len() > 2 << 20);
        let albums = r#"{"subsonic-response":{"status":"ok","artist":{"album":[{"id":201,"name":"Sky","artist":"Vega","coverArt":"al-201"}]}}}"#;
        let songs = r#"{"subsonic-response":{"status":"ok","album":{"song":[{"id":8,"title":"A","discNumber":2,"track":1},{"id":9,"title":"Z","discNumber":1,"track":4}]}}}"#;
        let (base, worker) = mock(vec![
            (JSON, OK),
            (JSON, folders),
            (JSON, &artists),
            (JSON, albums),
            (JSON, songs),
        ]);
        let mut browser = Browser::default();
        browser
            .add(Source::connect("Airsonic", airsonic(&base, "test", "fixture").unwrap()).unwrap());
        let lib = browser.libraries().remove(0);
        assert!(
            browser
                .catalog(Some(lib.clone()), Tracks, "../201", "", false)
                .is_err()
        );
        let mut artists = browser
            .catalog(Some(lib.clone()), Artists, "", "", false)
            .unwrap();
        assert!(artists.fetch().unwrap().is_empty());
        assert_eq!(artists.items.len(), 50_000 - 2);
        assert_eq!(artists.items[0].title, "Vega");
        let mut albums = browser
            .catalog(Some(lib.clone()), Albums, &artists.items[0].id, "", false)
            .unwrap();
        assert!(albums.fetch().unwrap().is_empty());
        assert_eq!(albums.items.len(), 1);
        assert_eq!(albums.items[0].cover_id.as_deref(), Some("al-201"));
        let album = albums.items[0].id.clone();
        assert!(!browser.accept(albums, &Vec::new()).unwrap());
        let mut tracks = browser
            .catalog(Some(lib), Tracks, &album, "", false)
            .unwrap();
        let hits = tracks.fetch().unwrap();
        assert_eq!([&hits[0].1.title, &hits[1].1.title], ["Z", "A"]);
        assert!(!browser.accept(tracks, &hits).unwrap());
        let requests = worker.join().unwrap();
        assert!(requests[2].contains("getArtists.view"));
        assert!(requests[2].contains("musicFolderId=7"));
        assert!(requests[3].contains("getArtist.view"));
        assert!(requests[3].ends_with("&id=2"));
        assert!(requests[4].ends_with("&id=201"));
    }

    #[test]
    fn navidrome_pages_artist_search_and_fetches_one_discography_with_a_single_folder() {
        let artists: Vec<_> = (1..=crate::LIMIT)
            .map(|id| json!({"id":id,"name":"Artist"}))
            .collect();
        let first = json!({"subsonic-response":{"status":"ok","searchResult3":{"artist":artists}}})
            .to_string();
        let (base, worker) = mock(vec![
            (JSON, OK),
            (JSON, FOLDERS),
            (JSON, &first),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","searchResult3":{"artist":[{"id":"201","name":"Vega"}]}}}"#,
            ),
            (
                JSON,
                r#"{"subsonic-response":{"status":"ok","artist":{"album":[{"id":"91","name":"Sky"}]}}}"#,
            ),
        ]);
        let mut browser = Browser::default();
        browser.add(Source::connect("Navidrome", navidrome(&base, "fixture").unwrap()).unwrap());
        let lib = browser.libraries().remove(0);
        for more in [false, true] {
            let mut page = browser
                .catalog(Some(lib.clone()), LibraryView::Artists, "", "Art", more)
                .unwrap();
            let hits = page.fetch().unwrap();
            assert_eq!(page.items.len(), if more { 1 } else { crate::LIMIT });
            assert_eq!(browser.accept(page, &hits).unwrap(), !more);
        }
        let mut albums = browser
            .catalog(Some(lib), LibraryView::Albums, "201", "", false)
            .unwrap();
        albums.fetch().unwrap();
        assert_eq!(albums.items[0].title, "Sky");
        let requests = worker.join().unwrap();
        assert!(requests[3].contains("query=Art&musicFolderId=7&artistCount=200&artistOffset=200"));
        assert!(requests[4].contains("getArtist.view"));
        assert!(requests[4].ends_with("&id=201"));
    }

    #[test]
    fn artist_search_keeps_sources_separate_and_retries_only_the_failed_library() {
        use LibraryView::*;
        let artist = r#"{"subsonic-response":{"status":"ok","searchResult3":{"artist":[{"id":"22","name":"R&B"}]}}}"#;
        let album = r#"{"subsonic-response":{"status":"ok","searchResult3":{"album":[{"id":"88","name":"Sun","artist":"R&B"}]}}}"#;
        let mut browser = Browser::default();
        let mut workers = vec![];
        for i in 0..3 {
            let mut responses = vec![(JSON, OK), (JSON, FOLDERS)];
            if i == 1 {
                responses.push((JSON, "invalid"));
            }
            responses.push((JSON, artist));
            if i == 2 {
                responses.push((JSON, album));
            }
            let (base, worker) = mock(responses);
            let session = airsonic(&base, "test", "fixture").unwrap();
            browser.add(Source::connect("Airsonic", session).unwrap());
            workers.push(worker);
        }
        let mut page = browser
            .catalog(None, Artists, "", "  R&B  ", false)
            .unwrap();
        let hits = page.fetch().unwrap();
        assert!(hits.is_empty());
        assert_eq!(
            page.items
                .iter()
                .map(|i| (i.id.as_str(), i.library_index))
                .collect::<Vec<_>>(),
            [("22", 0), ("22", 2)]
        );
        assert!(browser.accept(page, &hits).unwrap());
        assert!(browser.catalog(None, Albums, "", "R&B", true).is_err());
        assert!(browser.catalog(None, Artists, "", "other", true).is_err());
        let mut next = browser.catalog(None, Artists, "", "R&B", true).unwrap();
        let hits = next.fetch().unwrap();
        assert_eq!(next.items.len(), 1);
        assert_eq!(next.items[0].library_index, 1);
        assert!(!browser.accept(next, &hits).unwrap());
        let third = browser.libraries().remove(2);
        let mut search = browser
            .catalog(Some(third), Albums, "", "Sun", false)
            .unwrap();
        assert!(search.fetch().unwrap().is_empty());
        assert_eq!(search.items[0].subtitle, "R&B");
        assert!(browser.sources().iter().all(|s| s.tracks.is_empty()));
        for (i, worker) in workers.into_iter().enumerate() {
            let calls = worker.join().unwrap();
            assert!(calls[2].contains("search3.view"));
            assert!(calls[2].contains("query=R%26B&musicFolderId=7&artistCount=200&artistOffset=0&albumCount=0&songCount=0"));
            if i == 2 {
                assert!(calls[3].contains("query=Sun&musicFolderId=7&albumCount=200&albumOffset=0&artistCount=0&songCount=0"));
            }
        }
    }

    #[test]
    fn browsed_tracks_stay_until_the_limit_and_the_playing_catalog_survives_it() {
        let (base, worker) = mock(vec![(JSON, OK), (JSON, FOLDERS)]);
        let mut browser = Browser::default();
        let source = Source::connect("Navidrome", navidrome(&base, "fixture").unwrap()).unwrap();
        let scope = source.scope.clone();
        browser.add(source);
        let show = |browser: &mut Browser, ids: std::ops::Range<usize>| {
            let search = browser.request(None, "", false).unwrap();
            let hits = ids
                .map(|id| {
                    let id = id.to_string();
                    (
                        scope.clone(),
                        Track {
                            id,
                            ..Track::default()
                        },
                    )
                })
                .collect();
            browser.accept(search, &hits).unwrap();
        };
        show(&mut browser, 0..1);
        browser.set_catalog_queue(true);
        show(&mut browser, 1..RETAINED);
        show(&mut browser, RETAINED..RETAINED + 1);
        assert_eq!(browser.sources()[0].tracks.len(), RETAINED + 1);
        for i in 1..4 {
            let start = i * 2 * RETAINED;
            show(&mut browser, start..start + RETAINED + 1);
            let source = &browser.sources()[0];
            assert_eq!(source.tracks.len(), RETAINED + 1);
            assert!(source.track("0").is_some());
            assert!(source.known().any(|t| t.id == "0"));
        }
        browser.reset();
        assert!(browser.sources()[0].tracks.is_empty());
        assert!(browser.sources()[0].track("0").is_some());
        browser.set_catalog_queue(false);
        assert!(browser.sources()[0].track("0").is_none());
        worker.join().unwrap();
    }

    #[test]
    fn search_scopes_server_ids_and_discards_late_responses() {
        let mut browser = Browser::default();
        let mut workers = vec![];
        for _ in 0..2 {
            let (base, worker) = mock(vec![(JSON, OK), (JSON, FOLDERS), (JSON, SONG)]);
            browser
                .add(Source::connect("Navidrome", navidrome(&base, "fixture").unwrap()).unwrap());
            workers.push(worker);
        }
        let libs = browser.libraries();
        let mut expired = browser
            .request(Some(libs[1].clone()), "old", false)
            .unwrap();
        let mut search = browser.request(None, "  Gruß  ", false).unwrap();
        assert!(expired.fetch().is_err());
        let hits = search.fetch().unwrap();
        assert_eq!(hits.len(), 2);
        assert_ne!(hits[0].0, hits[1].0);
        assert!(!browser.accept(search, &hits).unwrap());
        assert!(
            browser
                .sources()
                .iter()
                .all(|s| s.tracks["201"].title == "Gruß")
        );
        assert!(
            browser
                .request(Some(libs[0].clone()), "Gruß", true)
                .is_err()
        );
        let late = browser.request(None, "", false).unwrap();
        browser.disconnect();
        assert!(browser.accept(late, &hits).is_err());
        assert!(browser.request(Some(libs[1].clone()), "", false).is_err());
        for worker in workers {
            assert!(worker.join().unwrap()[2].contains("query=Gru%C3%9F&musicFolderId=7"));
        }
    }

    #[test]
    fn pages_fill_across_folders_and_an_offline_server_stays_retryable() {
        let indexes = r#"{"subsonic-response":{"status":"ok","indexes":{"index":[{"artist":[{"id":"12"},{"id":"13"}]}]}}}"#;
        let one = r#"{"subsonic-response":{"status":"ok","directory":{"child":[{"id":42,"title":"One"}]}}}"#;
        let two = r#"{"subsonic-response":{"status":"ok","directory":{"child":[{"id":43,"title":"Two"}]}}}"#;
        let (folders, walk) = mock(vec![
            (JSON, OK),
            (JSON, FOLDERS),
            (JSON, indexes),
            (JSON, one),
            (JSON, two),
        ]);
        let (offline, retry) = mock(vec![
            (JSON, OK),
            (JSON, FOLDERS),
            (JSON, "invalid"),
            (JSON, "invalid"),
            (JSON, SONG),
        ]);
        let mut browser = Browser::default();
        browser.add(
            Source::connect("Airsonic", airsonic(&folders, "alice", "fixture").unwrap()).unwrap(),
        );
        browser.add(Source::connect("Navidrome", navidrome(&offline, "fixture").unwrap()).unwrap());
        let mut first = browser.request(None, "", false).unwrap();
        let hits = first.fetch().unwrap();
        let titles: Vec<_> = hits.iter().map(|(_, t)| t.title.as_str()).collect();
        assert_eq!(titles, ["One", "Two"]);
        assert!(browser.accept(first, &hits).unwrap());
        assert!(browser.request(None, "", true).unwrap().fetch().is_err());
        let mut again = browser.request(None, "", true).unwrap();
        let hits = again.fetch().unwrap();
        assert_eq!(hits[0].1.title, "Gruß");
        assert!(!browser.accept(again, &hits).unwrap());
        let requests = walk.join().unwrap();
        assert!(requests[3].ends_with("&id=12"));
        assert!(requests[4].ends_with("&id=13"));
        assert!(retry.join().unwrap()[4].contains("songOffset=0"));
    }

    #[test]
    fn account_without_audio_libraries_is_rejected() {
        let (base, worker) = mock(vec![(JSON, OK), (JSON, OK)]);
        let source = Source::connect("Navidrome", navidrome(&base, "fixture").unwrap());
        assert_eq!(source.err().as_deref(), Some("No playable tracks found."));
        worker.join().unwrap();
    }

    #[test]
    fn failed_page_and_refresh_preserve_the_previous_cursor() {
        let songs: Vec<_> = (1..=crate::LIMIT)
            .map(|id| json!({"id":id,"title":"Track"}))
            .collect();
        let page =
            json!({"subsonic-response":{"status":"ok","searchResult3":{"song":songs}}}).to_string();
        let (base, worker) = mock(vec![
            (JSON, OK),
            (JSON, FOLDERS),
            (JSON, &page),
            (JSON, "invalid"),
            (JSON, "invalid"),
            (JSON, SONG),
            (JSON, FOLDERS),
        ]);
        let mut browser = Browser::default();
        browser.add(Source::connect("Navidrome", navidrome(&base, "fixture").unwrap()).unwrap());
        let mut first = browser.request(None, "", false).unwrap();
        let tracks = first.fetch().unwrap();
        assert!(browser.accept(first, &tracks).unwrap());
        assert!(browser.request(None, "", true).unwrap().fetch().is_err());
        let failed = browser.refresh()();
        assert!(browser.apply(failed).is_err());
        let mut retry = browser.request(None, "", true).unwrap();
        let tracks = retry.fetch().unwrap();
        assert_eq!(tracks[0].1.title, "Gruß");
        assert!(!browser.accept(retry, &tracks).unwrap());
        let refresh = browser.refresh()();
        browser.apply(refresh).unwrap();
        assert!(browser.request(None, "", true).is_err());
        let requests = worker.join().unwrap();
        for index in [3, 5] {
            assert!(requests[index].contains("songOffset=200"));
        }
    }
}
