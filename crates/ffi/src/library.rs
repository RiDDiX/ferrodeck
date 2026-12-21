//! Hosts run file and network operations on background threads.
use super::{PlaybackError, PlaybackError::Unavailable};
use ferrodeck_cache::{Cache, Usage as CacheInfo};
use ferrodeck_playlists::{Format, Library, Playlist as SavedList, Track as MusicTrack};
use ferrodeck_providers::ServerPlaylist;
use ferrodeck_providers::browser::{Browser, LibraryItem, LibraryView, MediaLibrary, Source};
use ferrodeck_providers::{
    self as providers, Book, Chapter, OAuth, Remote, RemoteTrack, Roon, Session, Track, Transport,
    Zone,
};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

type Result<T> = std::result::Result<T, PlaybackError>;

impl From<std::io::Error> for PlaybackError {
    fn from(error: std::io::Error) -> Self {
        Self::from(error.to_string())
    }
}

#[uniffi::remote(Record)]
pub struct MusicTrack {
    pub provider: String,
    pub id: String,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Option<u32>,
}

#[uniffi::remote(Record)]
pub struct MediaLibrary {
    pub provider: String,
    pub service: String,
    pub id: String,
    pub name: String,
    pub is_music: bool,
}

#[uniffi::remote(Enum)]
pub enum LibraryView {
    Artists,
    Albums,
    Tracks,
}

#[uniffi::remote(Record)]
pub struct LibraryItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub cover_id: Option<String>,
    pub library_index: u32,
}

#[derive(uniffi::Record)]
pub struct CatalogPage {
    pub items: Vec<LibraryItem>,
    pub tracks: Vec<MusicTrack>,
    pub has_more: bool,
    #[uniffi(default = None)]
    pub continuation: Option<u64>,
}

#[uniffi::remote(Record)]
pub struct SavedList {
    pub name: String,
    pub tracks: Vec<MusicTrack>,
}

#[derive(uniffi::Record)]
pub struct PlaylistChoice {
    pub name: String,
    pub included: bool,
}

#[uniffi::remote(Record)]
pub struct ServerPlaylist {
    pub provider: String,
    pub id: String,
    pub name: String,
}

#[uniffi::remote(Record)]
pub struct CacheInfo {
    pub audio: u64,
    pub covers: u64,
    pub limit: u64,
    pub automatic: bool,
}

#[uniffi::remote(Record)]
pub struct RemoteTrack {
    pub id: u64,
    pub title: String,
    pub artist: String,
}

#[derive(uniffi::Record)]
pub struct RemotePage {
    pub tracks: Vec<RemoteTrack>,
    pub more: bool,
}

#[uniffi::remote(Record)]
pub struct Zone {
    pub id: String,
    pub name: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub volume: Option<u32>,
}

#[uniffi::remote(Enum)]
pub enum Transport {
    Previous,
    Play,
    Pause,
    Next,
    VolumeUp,
    VolumeDown,
}

#[uniffi::remote(Record)]
pub struct Chapter {
    pub start: f64,
    pub title: String,
}

#[uniffi::remote(Record)]
pub struct Book {
    pub resume: f64,
    pub chapters: Vec<Chapter>,
}

#[derive(uniffi::Record)]
pub struct Authorization {
    pub service: String,
    pub token: String,
}

enum Challenge {
    Plex(providers::PlexChallenge),
    Jellyfin(providers::Challenge),
}

enum Device {
    Http(Remote, Option<Vec<Zone>>),
    Mpd(providers::Mpd),
    Roon(Box<Roon>),
}

#[derive(uniffi::Object)]
pub struct MusicLibrary {
    pub(super) cache: Cache,
    lists: Mutex<Library>,
    browser: Mutex<Browser>,
    pending: Mutex<Option<Challenge>>,
    oauth: Mutex<Option<(String, OAuth)>>,
    remote: Mutex<Option<Device>>,
}

fn format(json: bool) -> Format {
    if json { Format::Json } else { Format::M3u8 }
}

fn music_track(scope: &str, track: &Track) -> MusicTrack {
    MusicTrack {
        provider: scope.into(),
        id: track.id.clone(),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        ..Default::default()
    }
}

impl MusicLibrary {
    fn store(&self) -> Result<MutexGuard<'_, Library>> {
        self.lists.lock().map_err(|_| Unavailable)
    }

    fn browser(&self) -> Result<MutexGuard<'_, Browser>> {
        self.browser.lock().map_err(|_| Unavailable)
    }

    fn register(&self, name: &'static str, sessions: Vec<Session>) -> Result<()> {
        let sources = Source::connect_servers(name, sessions)?;
        let mut browser = self.browser()?;
        for source in sources {
            browser.add(source);
        }
        Ok(())
    }

    fn fetch(&self, mut search: providers::browser::Search) -> Result<CatalogPage> {
        let (hits, pending) = search.fetch_batch()?;
        let continuation = pending.then(|| search.id());
        let items = std::mem::take(&mut search.items);
        let has_more = self.browser()?.accept(search, &hits)?;
        Ok(CatalogPage {
            items,
            tracks: hits
                .iter()
                .map(|(scope, track)| music_track(scope, track))
                .collect(),
            has_more,
            continuation,
        })
    }

    // An imported reference does not grant access to arbitrary server paths.
    pub(super) fn find(&self, track: &MusicTrack) -> Result<(Session, Track)> {
        let missing = || PlaybackError::invalid("source or track");
        let browser = self.browser()?;
        let source = browser
            .sources()
            .iter()
            .find(|s| s.matches_scope(&track.provider))
            .ok_or_else(missing)?;
        let session = &source.session;
        if let Some(info) = source.track(&track.id) {
            return Ok((session.clone(), info.clone()));
        }
        let info = session
            .saved_track(&track.provider, &track.id)
            .ok_or_else(missing)?;
        if !self
            .store()?
            .lists()
            .iter()
            .any(|list| list.includes(track))
        {
            return Err(missing());
        }
        Ok((session.clone(), info))
    }
}

#[uniffi::export]
impl MusicLibrary {
    #[uniffi::constructor]
    pub fn new(directory: String, cache_dir: String) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            cache: Cache::open(Path::new(&cache_dir).join("media"))?,
            lists: Mutex::new(Library::open(Path::new(&directory).join("playlists.json"))?),
            browser: Mutex::default(),
            pending: Mutex::default(),
            oauth: Mutex::default(),
            remote: Mutex::default(),
        }))
    }

    pub fn cache_info(&self) -> CacheInfo {
        self.cache.usage()
    }

    pub fn configure_cache(&self, megabytes: u64, automatic: bool) -> Result<()> {
        let bytes = megabytes
            .checked_mul(1_000_000)
            .ok_or_else(|| PlaybackError::invalid("MB"))?;
        self.cache.configure(bytes, automatic)?;
        Ok(())
    }

    pub fn clear_cache(&self) -> Result<()> {
        self.cache.clear()?;
        Ok(())
    }

    pub fn lists(&self) -> Result<Vec<SavedList>> {
        Ok(self.store()?.lists().to_vec())
    }

    pub fn playlist_membership(&self, tracks: Vec<MusicTrack>) -> Result<Vec<bool>> {
        Ok(self.store()?.membership(&tracks))
    }

    pub fn server_playlists(&self, track: MusicTrack) -> Result<Vec<ServerPlaylist>> {
        let (session, _) = self.find(&track)?;
        Ok(session.server_playlists()?)
    }

    pub fn save_to_server(
        &self,
        track: MusicTrack,
        playlist: Option<ServerPlaylist>,
        name: String,
    ) -> Result<()> {
        let (session, _) = self.find(&track)?;
        session.save_to_server(&track.provider, &track.id, playlist.as_ref(), &name)?;
        Ok(())
    }

    pub fn playlist_choices(&self, track: MusicTrack) -> Result<Vec<PlaylistChoice>> {
        Ok(self
            .store()?
            .lists()
            .iter()
            .map(|list| PlaylistChoice {
                name: list.name.clone(),
                included: list.includes(&track),
            })
            .collect())
    }

    pub fn create_list(&self, name: String) -> Result<u32> {
        Ok(self.store()?.create(&name)? as u32)
    }

    pub fn create_list_with_track(&self, name: String, track: MusicTrack) -> Result<u32> {
        Ok(self.store()?.create_with_track(&name, track)? as u32)
    }

    pub fn undo_playlist_add(&self, index: u32, track: MusicTrack, created: bool) -> Result<()> {
        self.store()?.undo_add(index as usize, &track, created)?;
        Ok(())
    }

    pub fn rename_list(&self, index: u32, name: String) -> Result<()> {
        self.store()?.rename(index as usize, &name)?;
        Ok(())
    }

    pub fn delete_list(&self, index: u32) -> Result<()> {
        self.store()?.delete(index as usize)?;
        Ok(())
    }

    pub fn add_track(&self, index: u32, track: MusicTrack) -> Result<()> {
        self.store()?.add(index as usize, track)?;
        Ok(())
    }

    pub fn remove_track(&self, index: u32, position: u32) -> Result<()> {
        self.store()?.remove(index as usize, position as usize)?;
        Ok(())
    }

    pub fn move_track(&self, index: u32, source: u32, destination: u32) -> Result<()> {
        self.store()?
            .move_track(index as usize, source as usize, destination as usize)?;
        Ok(())
    }

    pub fn move_list(&self, source: u32, destination: u32) -> Result<()> {
        self.store()?
            .move_list(source as usize, destination as usize)?;
        Ok(())
    }

    pub fn export_list(&self, index: u32, json: bool) -> Result<String> {
        Ok(self.store()?.export(index as usize, format(json))?)
    }

    pub fn import_list(
        &self,
        data: String,
        name: String,
        json: bool,
        local: Vec<MusicTrack>,
    ) -> Result<u32> {
        let mut catalog: Vec<_> = self
            .browser()?
            .sources()
            .iter()
            .flat_map(|source| source.known().map(|t| music_track(&source.scope, t)))
            .collect();
        catalog.extend(local.into_iter().filter(|track| track.provider.is_empty()));
        Ok(self
            .store()?
            .import(format(json), &data, &name, Path::new(""), &catalog)? as u32)
    }

    pub fn libraries(&self) -> Result<Vec<MediaLibrary>> {
        Ok(self.browser()?.libraries())
    }

    pub fn refresh_libraries(&self) -> Result<Vec<MediaLibrary>> {
        let fetch = self.browser()?.refresh();
        let discovery = fetch();
        let mut browser = self.browser()?;
        browser.apply(discovery)?;
        Ok(browser.libraries())
    }

    pub fn catalog(
        &self,
        selection: Option<MediaLibrary>,
        view: LibraryView,
        parent: String,
        query: String,
        more: bool,
    ) -> Result<CatalogPage> {
        let search = self
            .browser()?
            .catalog(selection, view, &parent, &query, more)?;
        self.fetch(search)
    }

    pub fn artwork(&self, selection: MediaLibrary, cover_id: String) -> Result<Vec<u8>> {
        let session = self.browser()?.session(&selection)?;
        Ok(self
            .cache
            .thumbnail(&selection.provider, &cover_id, 160, || {
                session.thumbnail(&cover_id, 160)
            })?)
    }

    pub fn continue_catalog(&self, id: u64) -> Result<CatalogPage> {
        let search = self.browser()?.resume(id)?;
        self.fetch(search)
    }

    pub fn set_catalog_queue(&self, playing: bool) -> Result<()> {
        self.browser()?.set_catalog_queue(playing);
        Ok(())
    }

    pub fn cover(&self, track: MusicTrack) -> Result<Vec<u8>> {
        let (session, info) = self.find(&track)?;
        let Some(id) = info.cover_id else {
            return Ok(Vec::new());
        };
        Ok(self
            .cache
            .cover(&track.provider, &id, || session.cover(&id))?)
    }

    pub fn book(&self, track: MusicTrack) -> Result<Option<Book>> {
        let (session, info) = self.find(&track)?;
        Ok(session.book(&info.id)?)
    }

    pub fn start_login(
        &self,
        service: String,
        client_id: String,
        redirect: String,
    ) -> Result<String> {
        let attempt = OAuth::begin(&service, &client_id, &redirect)?;
        let url = attempt.url().to_owned();
        *self.oauth.lock().map_err(|_| Unavailable)? = Some((service, attempt));
        Ok(url)
    }

    pub fn finish_login(&self, callback: String) -> Result<Authorization> {
        let (service, attempt) = self
            .oauth
            .lock()
            .map_err(|_| Unavailable)?
            .take()
            .ok_or(Unavailable)?;
        let tokens = attempt.finish(&callback)?;
        Ok(Authorization {
            service,
            token: tokens.refresh.unwrap_or(tokens.access),
        })
    }

    pub fn login(
        &self,
        service: String,
        server: String,
        user: String,
        secret: String,
    ) -> Result<Option<String>> {
        self.pending.lock().map_err(|_| Unavailable)?.take();
        let (name, session) = match service.as_str() {
            "Plex" => {
                let pin = providers::begin_plex()?;
                let code = pin.code.clone();
                *self.pending.lock().map_err(|_| Unavailable)? = Some(Challenge::Plex(pin));
                return Ok(Some(code));
            }
            "Jellyfin" => {
                let pin = providers::begin(&server)?;
                let code = pin.code.clone();
                *self.pending.lock().map_err(|_| Unavailable)? = Some(Challenge::Jellyfin(pin));
                return Ok(Some(code));
            }
            "Navidrome" => ("Navidrome", providers::navidrome(&server, &secret)?),
            "WebDAV" => ("WebDAV", providers::webdav(&server, &user, &secret)?),
            "Emby" => ("Emby", providers::emby(&server, &user, &secret)?),
            "Airsonic" => ("Airsonic", providers::airsonic(&server, &user, &secret)?),
            "OpenSubsonic" => (
                "OpenSubsonic",
                providers::opensubsonic(&server, &user, &secret)?,
            ),
            "Audiobookshelf" => (
                "Audiobookshelf",
                providers::audiobookshelf(&server, &user, &secret)?,
            ),
            "Music Assistant" | "Volumio" | "Roon Server" => {
                let device = if service == "Roon Server" {
                    Device::Roon(Box::new(Roon::connect(&server)?))
                } else {
                    let remote = Remote::connect(&service, &server, &secret)?;
                    // Mobile clients save the token on success and immediately request the players.
                    let initial = (service == "Music Assistant")
                        .then(|| remote.zones())
                        .transpose()?;
                    Device::Http(remote, initial)
                };
                *self.remote.lock().map_err(|_| Unavailable)? = Some(device);
                return Ok(None);
            }
            "MPD" => {
                let mpd = providers::Mpd::connect(&server)?;
                mpd.zones()?;
                *self.remote.lock().map_err(|_| Unavailable)? = Some(Device::Mpd(mpd));
                return Ok(None);
            }
            _ => return Err(PlaybackError::invalid("service")),
        };
        self.register(name, vec![session])?;
        Ok(None)
    }

    pub fn restore_plex(&self, credential: Vec<u8>) -> Result<()> {
        self.register("Plex", providers::restore_plex(&credential)?)
    }

    /// None while pending, empty on Jellyfin approval, device credentials on Plex approval.
    pub fn confirm_login(&self) -> Result<Option<Vec<u8>>> {
        let mut pending = self.pending.lock().map_err(|_| Unavailable)?;
        let (name, sessions) = match pending.as_ref().ok_or(Unavailable)? {
            Challenge::Plex(pin) => ("Plex", pin.poll()?),
            Challenge::Jellyfin(pin) => ("Jellyfin", pin.poll()?.map(|s| vec![s])),
        };
        let Some(sessions) = sessions else {
            return Ok(None);
        };
        self.register(name, sessions)?;
        Ok(Some(match pending.take() {
            Some(Challenge::Plex(pin)) => pin.credential().to_vec(),
            _ => Vec::new(),
        }))
    }

    pub fn zones(&self) -> Result<Vec<Zone>> {
        Ok(
            match self.remote.lock().map_err(|_| Unavailable)?.as_mut() {
                None => Vec::new(),
                Some(Device::Http(remote, initial)) => {
                    initial.take().map_or_else(|| remote.zones(), Ok)?
                }
                Some(Device::Roon(roon)) => roon.zones()?,
                Some(Device::Mpd(mpd)) => mpd.zones()?,
            },
        )
    }

    pub fn assistant_connected(&self) -> Result<bool> {
        Ok(matches!(
            self.remote.lock().map_err(|_| Unavailable)?.as_ref(),
            Some(Device::Http(remote, _)) if remote.is_assistant()
        ))
    }

    pub fn tracks(&self, query: String, page: u32) -> Result<RemotePage> {
        let session = self.remote.lock().map_err(|_| Unavailable)?;
        let Some(Device::Http(remote, _)) = session.as_ref() else {
            return Err(Unavailable);
        };
        let (tracks, more) = remote.tracks(&query, page)?;
        Ok(RemotePage { tracks, more })
    }

    pub fn play_track(&self, id: String, track: u64, append: bool) -> Result<()> {
        let mut session = self.remote.lock().map_err(|_| Unavailable)?;
        let Some(Device::Http(remote, initial)) = session.as_mut() else {
            return Err(Unavailable);
        };
        initial.take();
        remote.play_track(&id, track, append)?;
        Ok(())
    }

    pub fn control(&self, zone: String, action: Transport) -> Result<()> {
        match self
            .remote
            .lock()
            .map_err(|_| Unavailable)?
            .as_mut()
            .ok_or(Unavailable)?
        {
            Device::Http(remote, initial) => {
                initial.take();
                remote.control(&zone, action)?;
            }
            Device::Roon(roon) => roon.control(&zone, action)?,
            Device::Mpd(mpd) => mpd.control(&zone, action)?,
        }
        Ok(())
    }

    pub fn source_matches(&self, provider: String, saved: String) -> Result<bool> {
        Ok(self
            .browser()?
            .sources()
            .iter()
            .any(|s| s.scope == provider && s.matches_scope(&saved)))
    }

    pub fn disconnect_source(&self, provider: String) -> Result<()> {
        let mut browser = self.browser()?;
        if !browser.sources().iter().any(|s| s.scope == provider) {
            return Err(Unavailable);
        }
        let sources = browser.remove(&provider);
        drop(browser);
        for source in sources {
            source.session.logout()?;
        }
        Ok(())
    }

    pub fn disconnect(&self) -> Result<()> {
        self.oauth.lock().map_err(|_| Unavailable)?.take();
        self.pending.lock().map_err(|_| Unavailable)?.take();
        self.remote.lock().map_err(|_| Unavailable)?.take();
        let sources = self.browser()?.disconnect();
        let mut result = Ok(());
        for source in sources {
            if let Err(e) = source.session.logout() {
                result = Err(e.into())
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_store_keeps_limits_and_private_file_references_separate() {
        let path = std::env::temp_dir().join(format!("ferrodeck-mobile-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let dir = path.to_str().unwrap();
        let open = || MusicLibrary::new(dir.into(), dir.into()).unwrap();
        let library = open();
        assert!(library.configure_cache(u64::MAX, true).is_err());
        library.configure_cache(256, false).unwrap();
        let index = library.create_list("Mobile".into()).unwrap();
        let song = MusicTrack {
            path: "content://documents/music/1".into(),
            title: "Song".into(),
            ..Default::default()
        };
        library.add_track(index, song.clone()).unwrap();
        let next = library
            .create_list_with_track("New".into(), song.clone())
            .unwrap();
        assert_eq!(
            library.playlist_membership(vec![song.clone()]).unwrap(),
            [true]
        );
        let choices = library.playlist_choices(song.clone()).unwrap();
        assert_eq!(choices[next as usize].name, "New");
        assert!(choices.iter().all(|list| list.included));
        library.undo_playlist_add(next, song.clone(), true).unwrap();
        for json in [true, false] {
            let data = library.export_list(index, json).unwrap();
            let id = library
                .import_list(data, "Copy".into(), json, vec![])
                .unwrap();
            assert_eq!(
                library.lists().unwrap()[id as usize].tracks[0].path,
                song.path
            );
        }
        library.clear_cache().unwrap();
        drop(library);
        let reopened = open();
        assert_eq!(reopened.lists().unwrap().len(), 3);
        assert_eq!(reopened.cache_info().limit, 256_000_000);
        assert!(!reopened.cache_info().automatic);
        assert!(reopened.find(&song).is_err());
        let redirect = "app.ferrodeck.android://auth/tidal";
        let auth = reopened
            .start_login("TIDAL".into(), "client".into(), redirect.into())
            .unwrap();
        assert!(auth.contains("code_challenge_method=S256"));
        assert!(
            reopened
                .finish_login("app.ferrodeck.android://auth/spotify".into())
                .is_err()
        );
        assert!(reopened.oauth.lock().unwrap().is_none());
        assert!(reopened.confirm_login().is_err());
        assert!(reopened.restore_plex(vec![1; 16]).is_err());
        assert!(
            !reopened
                .source_matches("Plex".into(), "Plex".into())
                .unwrap()
        );
        assert!(reopened.disconnect_source("Plex".into()).is_err());
        reopened.disconnect().unwrap();
        drop(reopened);
        std::fs::remove_dir_all(path).unwrap();
    }
}
