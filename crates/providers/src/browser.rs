//! Shared library discovery and paging for desktop and mobile.
use crate::{Cursor, Library, Session, Track};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Weak};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaLibrary {
    pub provider: String,
    pub service: String,
    pub id: String,
    pub name: String,
}

pub struct Source {
    pub name: &'static str,
    pub session: Session,
    pub scope: String,
    libraries: Vec<Library>,
    pub tracks: BTreeMap<String, Track>,
}

impl Source {
    pub fn connect(name: &'static str, session: Session) -> Result<Self, String> {
        let libraries = session
            .libraries()
            .and_then(|found| {
                if found.is_empty() {
                    Err("No playable tracks found.".to_owned())
                } else {
                    Ok(found)
                }
            })
            .inspect_err(|_| {
                let _ = session.logout();
            })?;
        Ok(Self {
            name,
            scope: session.cache_scope(),
            session,
            libraries,
            tracks: BTreeMap::new(),
        })
    }

    pub fn libraries(&self) -> impl Iterator<Item = MediaLibrary> + '_ {
        self.libraries.iter().map(|lib| MediaLibrary {
            provider: self.scope.clone(),
            service: self.name.into(),
            id: lib.id.clone(),
            name: lib.name.clone(),
        })
    }
}

#[derive(Default)]
pub struct Browser {
    sources: Vec<Source>,
    search: Option<Search>,
    active: Arc<()>,
}

pub type Hits = Vec<(String, Track)>;

pub struct Search {
    token: Weak<()>,
    selection: Option<MediaLibrary>,
    query: String,
    pending: VecDeque<(Session, MediaLibrary, Cursor)>,
}

impl Browser {
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    pub fn libraries(&self) -> Vec<MediaLibrary> {
        self.sources.iter().flat_map(Source::libraries).collect()
    }

    pub fn reset(&mut self) {
        self.active = Arc::default();
        self.search = None;
    }

    pub fn add(&mut self, source: Source) {
        self.reset();
        self.sources.retain(|s| s.scope != source.scope);
        self.sources.push(source);
    }

    pub fn remove(&mut self, name: &str) -> Option<Source> {
        let index = self.sources.iter().position(|s| s.name == name)?;
        self.reset();
        Some(self.sources.remove(index))
    }

    pub fn disconnect(&mut self) -> Vec<Source> {
        self.reset();
        std::mem::take(&mut self.sources)
    }

    // Snapshot the sessions so the network never holds the playback lock.
    pub fn refresh(&mut self) -> impl FnOnce() -> Discovery + use<> {
        self.active = Arc::default();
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
        let libraries = discovery.libraries?;
        self.reset();
        for (source, libraries) in self.sources.iter_mut().zip(libraries) {
            source.libraries = libraries;
        }
        Ok(())
    }

    pub fn request(
        &mut self,
        selection: Option<MediaLibrary>,
        query: &str,
        more: bool,
    ) -> Result<Search, String> {
        let query = query.trim();
        let pending = if more {
            self.search
                .as_ref()
                .filter(|s| s.selection == selection && s.query == query)
                .ok_or(crate::INVALID)?
                .pending
                .clone()
        } else {
            let mut pending = VecDeque::new();
            for source in &self.sources {
                for library in source.libraries() {
                    if selection.as_ref().is_none_or(|s| s == &library) {
                        pending.push_back((source.session.clone(), library, Cursor::default()));
                    }
                }
            }
            if selection.is_some() && pending.is_empty() {
                return Err(crate::INVALID.into());
            }
            pending
        };
        self.active = Arc::default();
        Ok(Search {
            token: Arc::downgrade(&self.active),
            selection,
            query: query.into(),
            pending,
        })
    }

    pub fn accept(&mut self, search: Search, hits: &Hits) -> Result<bool, String> {
        if !search.token.ptr_eq(&Arc::downgrade(&self.active)) {
            return Err("Cancelled".into());
        }
        // Keep fetched IDs and artwork available to the active queue across searches.
        for (scope, track) in hits {
            let source = self
                .sources
                .iter_mut()
                .find(|s| s.scope == *scope)
                .ok_or(crate::INVALID)?;
            source.tracks.insert(track.id.clone(), track.clone());
        }
        let more = !search.pending.is_empty();
        self.search = Some(search);
        Ok(more)
    }
}

pub struct Discovery {
    token: Weak<()>,
    libraries: Result<Vec<Vec<Library>>, String>,
}

impl Search {
    pub fn is_active(&self) -> bool {
        self.token.strong_count() > 0
    }

    pub fn fetch(&mut self) -> Result<Hits, String> {
        let mut hits = vec![];
        let mut failure = None;
        // Visit each selected library once per search page. Fill the page across small server pages.
        for _ in 0..self.pending.len() {
            let Some((session, library, mut cursor)) = self.pending.pop_front() else {
                break;
            };
            loop {
                if !self.is_active() {
                    return Err("Cancelled".into());
                }
                let (tracks, more) = match session.browse(&library.id, &self.query, &mut cursor) {
                    Ok(page) => page,
                    // An unreachable server keeps its cursor, so Load more retries it.
                    Err(error) => {
                        failure.get_or_insert(error);
                        self.pending.push_back((session, library, cursor));
                        break;
                    }
                };
                hits.extend(tracks.into_iter().map(|t| (library.provider.clone(), t)));
                if more && hits.len() < crate::LIMIT {
                    continue;
                }
                if more {
                    self.pending.push_back((session, library, cursor));
                }
                break;
            }
            if self.query.is_empty() && hits.len() >= crate::LIMIT {
                break;
            }
        }
        match failure {
            Some(error) if hits.is_empty() => Err(error),
            _ => Ok(hits),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{airsonic, navidrome, tests::mock};
    use serde_json::json;

    const JSON: &str = "application/json";
    const OK: &str = r#"{"subsonic-response":{"status":"ok"}}"#;
    const FOLDERS: &str = r#"{"subsonic-response":{"status":"ok","musicFolders":{"musicFolder":[{"id":7,"name":"Music"}]}}}"#;
    const SONG: &str = r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":201,"title":"Gruß"}]}}}"#;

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
