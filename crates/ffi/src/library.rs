//! Hosts run file and network operations on background threads.
use super::{PlaybackError, PlaybackError::Unavailable};
use ferrodeck_cache::{Cache, Usage as CacheInfo};
use ferrodeck_playlists::{Format, Library, Playlist as SavedList, Track as MusicTrack};
use ferrodeck_providers::{
    self as providers, Book, Chapter, OAuth, Remote, Roon, Session, Track, Transport, Zone,
};
use std::collections::BTreeMap;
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
pub struct SavedList {
    pub name: String,
    pub tracks: Vec<MusicTrack>,
}

#[uniffi::remote(Record)]
pub struct CacheInfo {
    pub audio: u64,
    pub covers: u64,
    pub limit: u64,
    pub automatic: bool,
}

#[uniffi::remote(Record)]
pub struct Zone {
    pub id: String,
    pub name: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

#[uniffi::remote(Enum)]
pub enum Transport {
    Previous,
    Play,
    Pause,
    Next,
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
    Http(Remote),
    Roon(Box<Roon>),
}

#[derive(uniffi::Object)]
pub struct MusicLibrary {
    pub(super) cache: Cache,
    lists: Mutex<Library>,
    sessions: Mutex<BTreeMap<String, (Session, Vec<Track>)>>,
    pending: Mutex<Option<Challenge>>,
    oauth: Mutex<Option<(String, OAuth)>>,
    remote: Mutex<Option<Device>>,
}

fn format(json: bool) -> Format {
    if json { Format::Json } else { Format::M3u8 }
}

impl MusicLibrary {
    fn store(&self) -> Result<MutexGuard<'_, Library>> {
        self.lists.lock().map_err(|_| Unavailable)
    }

    fn register(&self, session: Session) -> Result<()> {
        let tracks = session.tracks()?;
        self.sessions
            .lock()
            .map_err(|_| Unavailable)?
            .insert(session.cache_scope(), (session, tracks));
        Ok(())
    }

    // An imported reference does not grant access to arbitrary server paths.
    pub(super) fn find(&self, track: &MusicTrack) -> Result<(Session, Track)> {
        let missing = || PlaybackError::invalid("source or track");
        let sessions = self.sessions.lock().map_err(|_| Unavailable)?;
        let (session, tracks) = sessions.get(&track.provider).ok_or_else(missing)?;
        if let Some(info) = tracks.iter().find(|t| t.id == track.id) {
            return Ok((session.clone(), info.clone()));
        }
        let info = session
            .saved_track(&track.provider, &track.id)
            .ok_or_else(missing)?;
        if !self.store()?.lists().iter().any(|list| {
            list.tracks
                .iter()
                .any(|t| t.provider == track.provider && t.id == track.id)
        }) {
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
            sessions: Mutex::default(),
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

    pub fn create_list(&self, name: String) -> Result<u32> {
        Ok(self.store()?.create(&name)? as u32)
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
        let mut catalog = self.catalog()?;
        catalog.extend(local.into_iter().filter(|track| track.provider.is_empty()));
        Ok(self
            .store()?
            .import(format(json), &data, &name, Path::new(""), &catalog)? as u32)
    }

    pub fn catalog(&self) -> Result<Vec<MusicTrack>> {
        Ok(self
            .sessions
            .lock()
            .map_err(|_| Unavailable)?
            .iter()
            .flat_map(|(provider, (_, tracks))| {
                tracks.iter().map(|t| MusicTrack {
                    provider: provider.clone(),
                    id: t.id.clone(),
                    title: t.title.clone(),
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    ..Default::default()
                })
            })
            .collect())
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

    pub fn progress(&self, track: MusicTrack, seconds: f64, duration: f64) -> Result<()> {
        let (session, info) = self.find(&track)?;
        Ok(session.progress(&info.id, seconds, duration)?)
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
        let session = match service.as_str() {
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
            "Navidrome" => providers::navidrome(&server, &secret)?,
            "Emby" => providers::emby(&server, &user, &secret)?,
            "Airsonic" => providers::airsonic(&server, &user, &secret)?,
            "Audiobookshelf" => providers::audiobookshelf(&server, &user, &secret)?,
            "Music Assistant" | "Volumio" | "Roon Server" => {
                let device = if service == "Roon Server" {
                    Device::Roon(Box::new(Roon::connect(&server)?))
                } else {
                    Device::Http(Remote::connect(&service, &server, &secret)?)
                };
                *self.remote.lock().map_err(|_| Unavailable)? = Some(device);
                return Ok(None);
            }
            _ => return Err(PlaybackError::invalid("service")),
        };
        self.register(session)?;
        Ok(None)
    }

    pub fn confirm_login(&self) -> Result<bool> {
        let mut pending = self.pending.lock().map_err(|_| Unavailable)?;
        let session = match pending.as_ref().ok_or(Unavailable)? {
            Challenge::Plex(pin) => pin.poll()?,
            Challenge::Jellyfin(pin) => pin.poll()?,
        };
        let Some(session) = session else {
            return Ok(false);
        };
        pending.take();
        self.register(session)?;
        Ok(true)
    }

    pub fn zones(&self) -> Result<Vec<Zone>> {
        Ok(
            match self.remote.lock().map_err(|_| Unavailable)?.as_ref() {
                None => Vec::new(),
                Some(Device::Http(remote)) => remote.zones()?,
                Some(Device::Roon(roon)) => roon.zones()?,
            },
        )
    }

    pub fn control(&self, zone: String, action: Transport) -> Result<()> {
        match self
            .remote
            .lock()
            .map_err(|_| Unavailable)?
            .as_ref()
            .ok_or(Unavailable)?
        {
            Device::Http(remote) => remote.control(&zone, action)?,
            Device::Roon(roon) => roon.control(&zone, action)?,
        }
        Ok(())
    }

    pub fn disconnect(&self) -> Result<()> {
        self.oauth.lock().map_err(|_| Unavailable)?.take();
        self.pending.lock().map_err(|_| Unavailable)?.take();
        self.remote.lock().map_err(|_| Unavailable)?.take();
        let sessions = std::mem::take(&mut *self.sessions.lock().map_err(|_| Unavailable)?);
        let mut result = Ok(());
        for (session, _) in sessions.values() {
            if let Err(e) = session.logout() {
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
        reopened.disconnect().unwrap();
        drop(reopened);
        std::fs::remove_dir_all(path).unwrap();
    }
}
