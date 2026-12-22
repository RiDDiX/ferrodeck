use ferrodeck_audio::{Player, Prepared};
use ferrodeck_cache::Cache;
use ferrodeck_core::{Queue, clock};
use ferrodeck_playlists::Track as Entry;
use ferrodeck_providers::browser::{Browser, Discovery, Hits, LibraryView, Search, Source};
use ferrodeck_providers::{Book, ServerPlaylist, Session, Track, Transfer};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};

use crate::{
    CollectionState, LibraryPanel, LibraryTab, PlayerWindow, ResultRow, library,
    media::{Metadata, file_entry, local},
    state::{Position, Store},
};

pub enum Command {
    Restore,
    /// Show the playing queue again after browsing.
    Queue,
    /// Wakes the worker to write changed settings.
    Settings,
    Files(Vec<PathBuf>),
    Folder(PathBuf),
    Scanned(Weak<()>, crate::folder::Scan),
    CancelFolder,
    Tags(Weak<()>, usize, Vec<Entry>),
    Connected(Vec<Source>, bool),
    Refresh(String, LibraryTab),
    Refreshed(Discovery, String, LibraryTab),
    Search(i32, String, LibraryTab),
    More,
    Tab(LibraryTab),
    Navigate(Option<(i32, String, String)>),
    Results(Box<Search>, Result<(Hits, bool), String>, bool),
    Browse(&'static str, String),
    Disconnect(&'static str, String),
    Playlist(String, Vec<Entry>, usize),
    ServerLists(Entry, i32),
    ServerSave(String, String, Option<ServerPlaylist>, String),
    Chapter(i32),
    Select(i32),
    Toggle,
    Skip(i32),
    Seek(f32),
    Volume(f32),
    Eq([f32; 10], f32),
    Mode(bool, bool),
    Deck(bool),
    Spectrum(bool),
    Visible(bool),
    Loaded(Transfer, Result<Box<Loaded>, String>),
    Cover(Transfer, image::RgbaImage),
    Finished,
    Close,
}

#[derive(Default)]
pub struct Catalog {
    pub rows: Mutex<Vec<Entry>>,
    pub playing: Mutex<Option<Entry>>,
}

impl Catalog {
    pub fn track(&self, index: i32) -> Option<Entry> {
        if index == -1 {
            self.playing.lock().unwrap().clone()
        } else {
            self.rows.lock().unwrap().get(index as usize).cloned()
        }
    }
}

#[test]
fn picker_keeps_the_playing_track_when_browsing_another_source() {
    let catalog = Catalog::default();
    let playing = file_entry(Path::new("playing.flac"));
    let visible = file_entry(Path::new("visible.flac"));
    *catalog.playing.lock().unwrap() = Some(playing.clone());
    catalog.rows.lock().unwrap().push(visible.clone());
    assert_eq!(catalog.track(-1), Some(playing));
    assert_eq!(catalog.track(0), Some(visible));
    assert_eq!(catalog.track(1), None);
}

fn entry(scope: &str, t: &Track) -> Entry {
    Entry {
        provider: scope.into(),
        id: t.id.clone(),
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        ..Default::default()
    }
}

fn captions(start: usize, rows: &[Entry], library: i32) -> impl Iterator<Item = ResultRow> {
    rows.iter().enumerate().map(move |(offset, t)| {
        let service = t.provider.split('-').next().unwrap_or_default();
        let detail = [
            t.artist.as_str(),
            &t.album,
            if library == 0 { service } else { "" },
        ];
        ResultRow {
            original: (start + offset) as i32,
            title: t.title.as_str().into(),
            detail: detail
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("  ·  ")
                .into(),
        }
    })
}

fn update_rows(
    model: &VecModel<ResultRow>,
    catalog: &Mutex<Vec<Entry>>,
    start: usize,
    rows: Vec<Entry>,
    library: i32,
) {
    if start == model.row_count() {
        model.extend(captions(start, &rows, library));
        catalog.lock().unwrap().extend(rows);
    } else {
        for row in captions(start, &rows, library) {
            model.set_row_data(row.original as usize, row);
        }
        for (old, new) in catalog.lock().unwrap()[start..].iter_mut().zip(rows) {
            *old = new;
        }
    }
}

#[test]
fn added_pages_preserve_captions_and_catalog_indices() {
    let rows = VecModel::default();
    let catalog = Mutex::default();
    let track = |title: &str| Entry {
        title: title.into(),
        provider: "Plex-server".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        ..Default::default()
    };
    update_rows(&rows, &catalog, 0, vec![track("First")], 0);
    update_rows(&rows, &catalog, 1, vec![track("Second")], 0);
    assert_eq!(rows.row_count(), 2);
    let first = rows.row_data(0).unwrap();
    assert_eq!(first.title, "First");
    assert_eq!(first.detail, "Artist  ·  Album  ·  Plex");
    let second = rows.row_data(1).unwrap();
    assert_eq!(second.original, 1);
    assert_eq!(
        catalog.lock().unwrap()[second.original as usize].title,
        "Second"
    );
}

#[test]
fn file_tags_replace_only_the_scanned_rows() {
    let files = vec![
        file_entry(Path::new("one.flac")),
        file_entry(Path::new("two.flac")),
    ];
    let rows = VecModel::from(captions(0, &files, -1).collect::<Vec<_>>());
    let mut tag = files[1].clone();
    tag.title = "Two".into();
    tag.artist = "Artist".into();
    tag.album = "Album".into();
    let catalog = Mutex::new(files);
    update_rows(&rows, &catalog, 1, vec![tag], -1);
    assert_eq!(rows.row_count(), 2);
    assert_eq!(rows.row_data(0).unwrap().title, "one");
    let second = rows.row_data(1).unwrap();
    assert_eq!(second.original, 1);
    assert_eq!(
        (second.title.as_str(), second.detail.as_str()),
        ("Two", "Artist  ·  Album")
    );
    assert_eq!(catalog.lock().unwrap()[1].title, "Two");
}

struct Reading {
    session: Session,
    id: String,
    book: Book,
    saved: u64,
}

enum Start {
    At(f64),
    /// A position stored on the server takes precedence over this one.
    Saved(f64),
}

pub struct Loaded {
    input: Prepared,
    meta: Metadata,
    seekable: bool,
    paused: bool,
    book: Option<Book>,
}

impl Loaded {
    fn prepare(
        session: &Session,
        track: &Track,
        transfer: &Transfer,
        start: Start,
        paused: bool,
        cache: &Cache,
        previous: Option<Book>,
    ) -> Result<Box<Self>, String> {
        let scope = session.cache_scope();
        let book = previous.or_else(|| session.book(&track.id).ok().flatten());
        let start = match start {
            Start::At(seconds) => seconds,
            Start::Saved(seconds) => book.as_ref().map_or(seconds, |b| b.resume),
        };
        let (input, mime, seekable) = Prepared::cached(cache, &scope, &track.id, start, || {
            let stream = session.stream(&track.id, transfer.clone())?;
            Ok((
                stream.byte_len(),
                stream.supports_ranges(),
                stream.mime().to_owned(),
                stream,
            ))
        })
        .map_err(|error| {
            if transfer.failed() {
                "Audio stream interrupted. Play the track again.".to_string()
            } else {
                error
            }
        })?;
        let meta = Metadata::server(track, &mime);
        Ok(Box::new(Self {
            input,
            meta,
            seekable,
            book,
            paused,
        }))
    }
}

/// Where the last launch stopped. Nothing is opened before the user presses play.
struct Resume {
    index: usize,
    seconds: f64,
    duration: Option<f64>,
}

struct Playback {
    store: Arc<Store>,
    name: String,
    visible_name: String,
    // The queue changed since it was last written.
    dirty: bool,
    kept: f64,
    resume: Option<Resume>,
    ui: slint::Weak<PlayerWindow>,
    tx: Weak<Sender<Command>>,
    player: Player,
    queue: Queue,
    cache: Cache,
    files: Arc<Vec<Entry>>,
    scan: Arc<()>,
    folder: Option<Arc<()>>,
    browser: Browser,
    location: library::Location,
    catalog: Arc<Catalog>,
    active: Arc<Vec<Entry>>,
    visible_list: Arc<Vec<Entry>>,
    reading: Option<Reading>,
    positions: Sender<(Session, String, f64, f64)>,
    deck: bool,
    spectrum: bool,
    visible: bool,
    transfer: Option<Transfer>,
    last_position: u64,
    monitoring: bool,
}

fn source(track: &Entry) -> &str {
    let name = track.provider.split('-').next().unwrap_or_default();
    if name.is_empty() { "Local" } else { name }
}

impl Playback {
    fn new(
        ui: slint::Weak<PlayerWindow>,
        tx: Weak<Sender<Command>>,
        cache: Cache,
        catalog: Arc<Catalog>,
        store: Arc<Store>,
        positions: Sender<(Session, String, f64, f64)>,
    ) -> Self {
        Self {
            store,
            name: String::new(),
            visible_name: String::new(),
            dirty: false,
            kept: 0.,
            resume: None,
            ui,
            tx,
            player: Player::default(),
            queue: Queue::default(),
            files: Arc::default(),
            scan: Arc::default(),
            folder: None,
            cache,
            catalog,
            active: Arc::default(),
            visible_list: Arc::default(),
            browser: Browser::default(),
            location: library::Location::new(-1, LibraryTab::None, String::new()),
            reading: None,
            positions,
            deck: false,
            spectrum: false,
            visible: true,
            transfer: None,
            last_position: u64::MAX,
            monitoring: false,
        }
    }

    fn update(&self, f: impl FnOnce(PlayerWindow) + Send + 'static) {
        let _ = self.ui.upgrade_in_event_loop(f);
    }

    fn position(&self) -> f64 {
        self.resume
            .as_ref()
            .map_or_else(|| self.player.position(), |r| r.seconds)
    }

    fn duration(&self) -> Option<f64> {
        self.resume
            .as_ref()
            .map_or_else(|| self.player.duration(), |r| r.duration)
            .filter(|d| *d > 0.)
    }

    /// Write the queue, position, and settings for the next launch.
    fn keep(&mut self) {
        if self.dirty || !self.active.is_empty() {
            if self.dirty {
                self.dirty = self.store.save_queue(&self.name, &self.active).is_err();
            }
            let position = Position {
                index: self.queue.current(),
                seconds: if self.completed() {
                    0.
                } else {
                    self.position()
                },
            };
            let _ = self.store.save_position(position);
        }
        let _ = self.store.flush();
        self.kept = self.position();
    }

    fn restore(&mut self) {
        let Some((queue, position)) = self.store.queue() else {
            return;
        };
        self.active = Arc::new(queue.tracks);
        self.name = queue.name;
        self.queue.replace(self.active.len());
        if self.name.is_empty() && self.active.iter().all(|t| t.provider.is_empty()) {
            self.files = self.active.clone();
        }
        if let Some(index) = position.index {
            self.queue.select(index);
        }
        self.browse(&self.name.clone(), self.active.clone());
        let Some(index) = position.index else { return };
        let track = &self.active[index];
        let meta = if track.provider.is_empty() {
            Metadata::read(Path::new(&track.path))
        } else {
            Metadata::saved(track)
        };
        self.resume = Some(Resume {
            index,
            seconds: position.seconds,
            duration: track.duration.map(f64::from),
        });
        self.show_track(meta, false, None);
    }

    fn browse(&mut self, source: &str, entries: Arc<Vec<Entry>>) {
        self.browser.reset();
        self.location = library::Location::new(-1, LibraryTab::None, String::new());
        self.update(|ui| {
            library::reset(&ui);
            ui.set_library_index(-1);
            ui.set_searching(false);
            ui.set_has_more(false);
        });
        self.visible_list = entries;
        self.display(source);
    }

    fn display(&mut self, source: &str) {
        self.visible_name = source.to_owned();
        let source = SharedString::from(source);
        let catalog = self.catalog.clone();
        let list = self.visible_list.as_ref().clone();
        let current = self.current_row();
        self.update(move |ui| {
            let titles = captions(0, &list, -1).collect::<Vec<_>>();
            *catalog.rows.lock().unwrap() = list;
            ui.set_queue_name(source);
            ui.set_titles(ModelRc::new(VecModel::from(titles)));
            ui.global::<CollectionState>().invoke_refresh_saved(false);
            ui.set_current(current);
        });
    }

    fn append_tracks(&mut self, hits: &Hits, append: bool) {
        if hits.is_empty() {
            return;
        }
        let start = self.visible_list.len();
        let rows: Vec<_> = hits.iter().map(|(scope, t)| entry(scope, t)).collect();
        let playing = append && Arc::ptr_eq(&self.active, &self.visible_list);
        if playing {
            // Release the queue alias before extending, avoiding a copy of earlier pages.
            self.active = Arc::default();
        }
        Arc::make_mut(&mut self.visible_list).extend_from_slice(&rows);
        if playing {
            self.active = self.visible_list.clone();
            self.queue.extend(self.active.len());
            self.dirty = true;
        }
        self.publish_rows(start, rows);
    }

    fn publish_rows(&self, start: usize, rows: Vec<Entry>) {
        let library = self.location.index();
        let catalog = self.catalog.clone();
        self.update(move |ui| {
            let titles = ui.get_titles();
            if let Some(model) = titles.as_any().downcast_ref::<VecModel<ResultRow>>() {
                let append = start == model.row_count();
                update_rows(model, &catalog.rows, start, rows, library);
                if append {
                    ui.global::<CollectionState>().invoke_refresh_saved(false);
                }
            }
        });
    }

    fn file_tags(&mut self, start: usize, rows: Vec<Entry>) {
        let visible = Arc::ptr_eq(&self.files, &self.visible_list);
        let playing = Arc::ptr_eq(&self.files, &self.active);
        if visible {
            self.visible_list = Arc::default();
        }
        if playing {
            self.active = Arc::default();
        }
        Arc::make_mut(&mut self.files)[start..start + rows.len()].clone_from_slice(&rows);
        if playing {
            self.active = self.files.clone();
            self.dirty = true;
        }
        if visible {
            self.visible_list = self.files.clone();
            self.publish_rows(start, rows);
        }
    }

    fn current_row(&self) -> i32 {
        if Arc::ptr_eq(&self.active, &self.visible_list) {
            self.queue.current().map_or(-1, |i| i as i32)
        } else {
            -1
        }
    }

    fn remote(&self, index: usize) -> Option<(&Source, Track)> {
        let t = self.active.get(index)?;
        let lib = self
            .browser
            .sources()
            .iter()
            .find(|l| l.matches_scope(&t.provider))?;
        let track = lib.track(&t.id).cloned().or_else(|| {
            let mut track = lib.session.saved_track(&t.provider, &t.id)?;
            track.title.clone_from(&t.title);
            track.artist.clone_from(&t.artist);
            track.album.clone_from(&t.album);
            Some(track)
        })?;
        Some((lib, track))
    }

    // A lost device or connection leaves the track unfinished.
    fn completed(&self) -> bool {
        self.player.completed() && !self.transfer.as_ref().is_some_and(Transfer::failed)
    }

    fn save_position(&mut self, force: bool) {
        let completed = self.completed();
        let Some(reading) = &mut self.reading else {
            return;
        };
        let Some(duration) = self.player.duration().filter(|d| *d > 0.) else {
            return;
        };
        let pos = if completed {
            duration
        } else {
            self.player.position().min(duration)
        };
        let sec = pos as u64;
        if sec != reading.saved && (force || sec.abs_diff(reading.saved) >= 15) {
            reading.saved = sec;
            let _ =
                self.positions
                    .send((reading.session.clone(), reading.id.clone(), pos, duration));
        }
    }

    fn stop(&mut self) {
        self.save_position(true);
        self.reading = None;
        if let Some(transfer) = self.transfer.take() {
            transfer.cancel();
        }
        self.player.stop();
        self.monitoring = false;
        self.last_position = u64::MAX;
    }

    fn clear(&mut self) {
        self.stop();
        self.show_pending(Entry::default());
        self.update(|ui| {
            ui.set_track(Default::default());
            ui.set_current(-1);
        });
    }

    /// Show what the queue knows about a track until it has loaded.
    fn show_pending(&self, track: Entry) {
        let catalog = self.catalog.clone();
        self.update(move |ui| {
            *catalog.playing.lock().unwrap() = None;
            ui.global::<CollectionState>().set_playing_saved(false);
            let mut view = crate::NowPlaying {
                source: source(&track).into(),
                title: track.title.into(),
                artist: track.artist.into(),
                album: track.album.into(),
                ..Default::default()
            };
            view.keep_cover(&ui.get_track());
            ui.set_track(view);
            ui.set_chapters(Default::default());
            ui.set_total("–:––".into());
            ui.set_seekable(false);
            ui.set_message("".into());
        });
    }

    fn play(&mut self, index: usize) {
        self.resume.take_if(|r| r.index != index);
        if !self.active[index].provider.is_empty() {
            self.stream(index, None, false);
        } else {
            self.stop();
            self.update(|ui| ui.set_chapters(Default::default()));
            let path = Path::new(&self.active[index].path);
            let start = self.resume.as_ref().map_or(0., |r| r.seconds);
            let error = self.player.open(path, start).err();
            let meta = Metadata::read(path);
            self.opened();
            self.show_track(meta, true, error);
            self.keep();
        }
    }

    /// Keep the saved position for another attempt if the track did not open.
    fn opened(&mut self) {
        if self.player.sample_rate() != 0 {
            self.resume = None;
        }
    }

    fn stream(&mut self, index: usize, seconds: Option<f64>, paused: bool) {
        let previous = seconds.and_then(|_| self.reading.as_ref().map(|r| r.book.clone()));
        // A restored track stays on screen until its source is back.
        if self.resume.is_none() || self.remote(index).is_some() {
            self.stop();
            self.show_pending(self.active[index].clone());
        }
        let Some((lib, track)) = self.remote(index) else {
            self.update(|ui| ui.set_message("Connect the source or match the track again.".into()));
            return;
        };
        let session = lib.session.clone();
        let start = seconds.map_or_else(
            || Start::Saved(self.resume.as_ref().map_or(0., |r| r.seconds)),
            Start::At,
        );
        let cache = self.cache.clone();
        let row = self.current_row();
        let transfer = Transfer::default();
        self.transfer = Some(transfer.clone());
        let tx = self.tx.clone();
        self.update(move |ui| {
            ui.set_current(row);
            let mut view = ui.get_track();
            view.format = crate::tr(&ui, "Loading track…").into();
            ui.set_track(view);
        });
        thread::spawn(move || {
            let result =
                Loaded::prepare(&session, &track, &transfer, start, paused, &cache, previous);
            let Some(command) = tx.upgrade() else { return };
            let ready = result.is_ok();
            if transfer.cancelled()
                || command
                    .send(Command::Loaded(transfer.clone(), result))
                    .is_err()
                || !ready
            {
                return;
            }
            // Start playback before fetching artwork.
            if let Some(id) = track.cover_id
                && let Ok(data) = cache.cover(&session.cache_scope(), &id, || session.cover(&id))
                && !transfer.cancelled()
                && let Some(image) = crate::media::decode_art(&data, 640)
            {
                let _ = command.send(Command::Cover(transfer, image));
            }
        });
    }

    fn show_track(&mut self, meta: Metadata, seekable: bool, error: Option<String>) {
        self.monitoring = self.player.playing() || (error.is_none() && self.player.finished());
        let duration = self.duration();
        let index = self.current_row();
        let catalog = self.catalog.clone();
        let playing = self
            .queue
            .current()
            .and_then(|i| self.active.get(i))
            .cloned();
        let source = playing.as_ref().map_or("Local", source).to_owned();
        self.update(move |ui| {
            *catalog.playing.lock().unwrap() = playing;
            ui.global::<CollectionState>().invoke_refresh_saved(true);
            ui.set_current(index);
            let mut view = meta.view(&source);
            view.keep_cover(&ui.get_track());
            ui.set_track(view);
            ui.set_total(
                duration
                    .map(|d| clock(d.round() as u64))
                    .unwrap_or_else(|| "–:––".into())
                    .into(),
            );
            ui.set_seekable(seekable && duration.is_some());
            ui.set_message(error.unwrap_or_default().into());
        });
    }

    fn advance(&mut self, backwards: bool, manual: bool) {
        if let Some(index) = self.queue.advance(backwards, manual) {
            self.play(index);
        }
    }

    fn search(&mut self, mut location: library::Location, more: bool) {
        let index = location.index();
        let libraries = self.browser.libraries();
        let selection = if index == 0 {
            None
        } else {
            let Some(library) = libraries.get((index - 1) as usize) else {
                return;
            };
            Some(library.clone())
        };
        let name = selection
            .as_ref()
            .map_or_else(String::new, |l| l.name.clone());
        let music = selection
            .as_ref()
            .map_or_else(|| libraries.iter().any(|l| l.is_music), |l| l.is_music);
        if !music {
            location.tab = LibraryTab::None;
        } else if location.tab == LibraryTab::None {
            location.tab = if index == 0 {
                LibraryTab::Tracks
            } else {
                LibraryTab::Albums
            };
        }
        let tab = location.tab;
        let (parent, title) = location.parent();
        let view = match tab {
            LibraryTab::Artists => LibraryView::Artists,
            LibraryTab::Albums => LibraryView::Albums,
            _ => LibraryView::Tracks,
        };
        let search = match self
            .browser
            .catalog(selection, view, parent, location.query(), more)
        {
            Ok(search) => search,
            Err(error) => {
                self.update(move |ui| ui.set_message(error.into()));
                return;
            }
        };
        let sessions = if !more && view != LibraryView::Tracks {
            self.browser
                .sources()
                .iter()
                .flat_map(|source| {
                    source
                        .libraries()
                        .map(|l| (l.provider, source.session.clone()))
                })
                .collect()
        } else {
            Vec::new()
        };
        let title = title.to_owned();
        let query = location.query().to_owned();
        self.location = location;
        self.show_libraries();
        let cache = self.cache.clone();
        self.update(move |ui| {
            ui.set_searching(true);
            if more {
                return;
            }
            library::reset(&ui);
            let panel = ui.global::<LibraryPanel>();
            panel.set_tab(tab);
            panel.set_parent_title(title.into());
            if !query.is_empty() || !music {
                panel.set_search_type(match tab {
                    LibraryTab::Artists => 1,
                    LibraryTab::Albums => 2,
                    _ => 0,
                });
            }
            if !sessions.is_empty() {
                library::thumbnails(&ui, sessions, cache);
            }
            ui.set_library_index(index);
            ui.set_search_term(query.into());
            ui.set_has_more(false);
        });
        if !more {
            self.visible_list = Arc::default();
            self.display(&name);
        }
        self.fetch_batch(search, more);
    }

    fn fetch_batch(&self, mut search: Search, append: bool) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = search.fetch_batch();
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(Command::Results(Box::new(search), result, append));
            }
        });
    }

    fn show_libraries(&self) {
        let libraries = self.browser.libraries();
        self.update(move |ui| {
            let names: Vec<crate::ResultRow> = libraries
                .into_iter()
                .map(|l| crate::ResultRow {
                    detail: if l.name == l.service {
                        Default::default()
                    } else {
                        l.service.into()
                    },
                    title: l.name.into(),
                    ..Default::default()
                })
                .collect();
            // The first entry searches all libraries.
            let all = (!names.is_empty()).then(crate::ResultRow::default);
            ui.set_library_names(ModelRc::new(VecModel::from_iter(
                all.into_iter().chain(names),
            )));
        });
    }

    fn show_accounts(&self, name: &'static str) {
        let Some(index) = crate::SERVICES.iter().position(|s| s.name == name) else {
            return;
        };
        let (labels, scopes): (Vec<_>, Vec<_>) = self
            .browser
            .sources()
            .iter()
            .filter(|s| s.name == name && !s.label.is_empty())
            .map(|s| (s.label.clone(), s.scope.clone()))
            .unzip();
        self.update(move |ui| {
            let model = ui.get_services();
            if let Some(mut item) = model.row_data(index) {
                item.accounts = ModelRc::new(VecModel::from(
                    labels
                        .into_iter()
                        .map(SharedString::from)
                        .collect::<Vec<_>>(),
                ));
                item.scopes = ModelRc::new(VecModel::from(
                    scopes
                        .into_iter()
                        .map(SharedString::from)
                        .collect::<Vec<_>>(),
                ));
                model.set_row_data(index, item);
            }
        });
    }

    fn dispatch(&mut self, command: Command) {
        if self.folder.is_some()
            && matches!(
                command,
                Command::CancelFolder
                    | Command::Files(_)
                    | Command::Playlist(..)
                    | Command::Select(_)
                    | Command::Search(..)
                    | Command::Navigate(_)
                    | Command::Tab(_)
            )
        {
            self.folder = None;
            self.update(|ui| ui.set_scanning_folder(false));
        }
        match command {
            Command::Restore => self.restore(),
            Command::Queue => self.browse(&self.name.clone(), self.active.clone()),
            Command::CancelFolder => (),
            Command::Folder(path) => {
                let live = Arc::downgrade(self.folder.insert(Arc::new(())));
                let tx = self.tx.clone();
                self.update(|ui| ui.set_scanning_folder(true));
                thread::spawn(move || {
                    let result = crate::folder::scan(&path, &live);
                    if live.strong_count() > 0
                        && let Some(tx) = tx.upgrade()
                    {
                        let _ = tx.send(Command::Scanned(live, result));
                    }
                });
            }
            Command::Scanned(live, result) => {
                if live.strong_count() == 0 {
                    return;
                }
                self.folder = None;
                self.update(|ui| ui.set_scanning_folder(false));
                match result {
                    Err(error) => self.update(move |ui| ui.set_message(error.into())),
                    Ok((paths, skipped)) => {
                        self.dispatch(Command::Files(paths));
                        if skipped {
                            self.update(|ui| {
                                if ui.get_message().is_empty() {
                                    ui.set_message("Some folders could not be read.".into());
                                }
                            });
                        }
                    }
                }
            }
            Command::Files(paths) => {
                if paths.is_empty() {
                    return;
                }
                self.scan = Arc::new(());
                self.files = Arc::new(paths.iter().map(|p| file_entry(p)).collect());
                self.browse("", self.files.clone());
                self.update(|ui| ui.set_page(0));
                self.dispatch(Command::Select(0));

                let live = Arc::downgrade(&self.scan);
                let tx = self.tx.clone();
                thread::spawn(move || {
                    let mut batch = Vec::new();
                    for (i, path) in paths.iter().enumerate() {
                        if live.strong_count() == 0 {
                            break;
                        }
                        batch.push(local(path));
                        if i == 0 || batch.len() == 64 || i + 1 == paths.len() {
                            let Some(tx) = tx.upgrade() else { break };
                            let start = i + 1 - batch.len();
                            if tx
                                .send(Command::Tags(
                                    live.clone(),
                                    start,
                                    std::mem::take(&mut batch),
                                ))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                });
            }
            Command::Tags(live, start, rows) => {
                if live.strong_count() > 0 {
                    self.file_tags(start, rows);
                }
            }
            Command::Connected(sources, browse) => {
                let Some((scope, name)) = sources.first().map(|s| (s.scope.clone(), s.name)) else {
                    return;
                };
                for source in sources {
                    self.browser.add(source);
                }
                self.show_accounts(name);
                self.show_libraries();
                if browse {
                    let index = self
                        .browser
                        .libraries()
                        .iter()
                        .position(|l| l.provider == scope)
                        .map_or(0, |i| i as i32 + 1);
                    self.dispatch(Command::Search(index, String::new(), LibraryTab::None));
                } else if self.location.index() >= 0 {
                    self.search(self.location.clone(), false);
                }
            }
            Command::Browse(name, scope) => {
                let libraries = self.browser.libraries();
                let index = libraries
                    .iter()
                    .position(|l| l.service == name && (scope.is_empty() || l.provider == scope))
                    .map_or(0, |i| i as i32 + 1);
                self.dispatch(Command::Search(index, String::new(), LibraryTab::None));
            }
            Command::Refresh(query, tab) => {
                let fetch = self.browser.refresh();
                let tx = self.tx.clone();
                self.update(|ui| ui.set_searching(true));
                thread::spawn(move || {
                    let result = fetch();
                    if let Some(tx) = tx.upgrade() {
                        let _ = tx.send(Command::Refreshed(result, query, tab));
                    }
                });
            }
            Command::Refreshed(result, query, tab) => {
                let previous = self.browser.libraries();
                let selected = previous.get((self.location.index() - 1) as usize);
                match self.browser.apply(result) {
                    Ok(()) => {
                        let index = self
                            .browser
                            .libraries()
                            .iter()
                            .position(|l| {
                                selected.is_some_and(|s| s.provider == l.provider && s.id == l.id)
                            })
                            .map_or(0, |i| i as i32 + 1);
                        self.dispatch(Command::Search(index, query, tab));
                    }
                    Err(error) if error != "Cancelled" => self.update(move |ui| {
                        ui.set_searching(false);
                        ui.set_message(error.into());
                    }),
                    _ => {}
                }
            }
            Command::Search(index, query, tab) => {
                let query = query.trim().to_owned();
                let tab = if query.is_empty() {
                    LibraryTab::None
                } else {
                    tab
                };
                self.search(library::Location::new(index, tab, query), false);
            }
            Command::More => self.search(self.location.clone(), true),
            Command::Tab(tab) => {
                if self.location.tab != LibraryTab::None {
                    self.search(
                        library::Location::new(self.location.index(), tab, String::new()),
                        false,
                    );
                }
            }
            Command::Navigate(item) => {
                let mut next = self.location.clone();
                if next.navigate(item) {
                    self.search(next, false);
                }
            }
            Command::Results(mut search, result, append) => {
                if !search.is_active() {
                    return;
                }
                let (hits, pending) = match result {
                    Ok(hits) => hits,
                    Err(error) => {
                        self.update(move |ui| {
                            ui.set_searching(false);
                            ui.set_message(error.into());
                        });
                        return;
                    }
                };
                let items = std::mem::take(&mut search.items);
                let id = search.id();
                let Ok(more) = self.browser.accept(*search, &hits) else {
                    return;
                };
                if matches!(self.location.tab, LibraryTab::Artists | LibraryTab::Albums) {
                    self.update(move |ui| library::append(&ui, items));
                } else {
                    self.append_tracks(&hits, append);
                }
                if pending && let Ok(next) = self.browser.resume(id) {
                    self.fetch_batch(next, true);
                    return;
                }
                self.update(move |ui| {
                    ui.set_searching(false);
                    ui.set_has_more(more);
                });
            }
            Command::Disconnect(name, scope) => {
                let sources = self
                    .browser
                    .remove(if scope.is_empty() { name } else { &scope });
                self.show_accounts(name);
                self.show_libraries();
                if !sources.is_empty() {
                    let removed = |track: &Entry| {
                        sources.iter().any(|lib| lib.matches_scope(&track.provider))
                    };
                    if self
                        .queue
                        .current()
                        .is_some_and(|i| removed(&self.active[i]))
                    {
                        self.clear();
                        self.queue.replace(0);
                        self.active = Arc::default();
                        self.resume = None;
                        self.dirty = true;
                        self.keep();
                    }
                    if self.location.index() >= 0 && !self.browser.sources().is_empty() {
                        self.dispatch(Command::Search(0, String::new(), LibraryTab::None));
                    } else if self.location.index() >= 0 || self.visible_list.iter().any(removed) {
                        self.browse("", self.files.clone());
                    }
                    let weak = self.ui.clone();
                    let store = self.store.clone();
                    thread::spawn(move || {
                        for lib in sources {
                            if crate::accounts::forget(&store, &lib.scope).is_err() {
                                let _ = weak.upgrade_in_event_loop(|ui| {
                                    ui.set_message("Could not remove the saved sign-in.".into())
                                });
                            }
                            if lib.session.logout().is_ok() {
                                continue;
                            }
                            let _ = weak.upgrade_in_event_loop(|ui| {
                                ui.set_message(
                                    "Disconnected locally. Could not sign out on the server."
                                        .into(),
                                )
                            });
                        }
                    });
                }
            }
            Command::ServerLists(track, request) => {
                let session = self
                    .browser
                    .sources()
                    .iter()
                    .find(|s| s.scope == track.provider)
                    .map(|s| s.session.clone());
                if let Some(tx) = self.tx.upgrade() {
                    crate::collections::load_server(self.ui.clone(), tx, session, track, request);
                }
            }
            Command::ServerSave(scope, id, list, name) => {
                let session = self
                    .browser
                    .sources()
                    .iter()
                    .find(|s| s.scope == scope)
                    .map(|s| s.session.clone());
                let ui = self.ui.clone();
                thread::spawn(move || {
                    let result = session
                        .ok_or_else(|| "This action is unavailable.".to_string())
                        .and_then(|s| s.save_to_server(&scope, &id, list.as_ref(), &name));
                    let _ = ui.upgrade_in_event_loop(move |ui| {
                        let state = ui.global::<CollectionState>();
                        state.set_saving(false);
                        match result {
                            Ok(()) => state.set_server_added(list.map_or(name, |l| l.name).into()),
                            Err(error) => state.set_save_error(error.into()),
                        }
                    });
                });
            }
            Command::Playlist(name, tracks, start) => {
                let mut catalog = None;
                let mut selected = 0;
                let mut resolved = vec![];
                let len = tracks.len();
                for (i, t) in tracks.into_iter().enumerate() {
                    if i == start {
                        selected = resolved.len();
                    }
                    if !t.path.is_empty() {
                        if Path::new(&t.path).is_file() {
                            resolved.push(t);
                            continue;
                        }
                        let known = catalog.get_or_insert_with(|| {
                            self.files
                                .iter()
                                .cloned()
                                .chain(self.browser.sources().iter().flat_map(|source| {
                                    source.known().map(|t| entry(&source.scope, t))
                                }))
                                .collect::<Vec<_>>()
                        });
                        if let Some(track) = t.resolve(known) {
                            resolved.push(track.clone());
                            continue;
                        }
                    } else if self.browser.sources().iter().any(|lib| {
                        lib.matches_scope(&t.provider)
                            && (lib.track(&t.id).is_some()
                                || lib.session.saved_track(&t.provider, &t.id).is_some())
                    }) {
                        resolved.push(t);
                        continue;
                    }
                    if i == start {
                        self.update(|ui| {
                            ui.set_message(
                                "Track unavailable. Open the file or connect the source.".into(),
                            )
                        });
                        return;
                    }
                }
                if selected >= resolved.len() {
                    return;
                }
                let skipped = len - resolved.len();
                self.browse(&name, Arc::new(resolved));
                self.update(|ui| ui.set_page(0));
                self.dispatch(Command::Select(selected as i32));
                if skipped > 0 {
                    self.update(move |ui| {
                        ui.set_message(
                            crate::tr(&ui, "Unavailable tracks: %1")
                                .replace("%1", &skipped.to_string())
                                .into(),
                        )
                    });
                }
            }
            Command::Chapter(index) => {
                if let Some(chapter) = self
                    .reading
                    .as_ref()
                    .and_then(|r| r.book.chapters.get(index as usize))
                    && let Some(i) = self.queue.current()
                {
                    self.stream(i, Some(chapter.start), !self.player.playing());
                }
            }
            Command::Select(i) => {
                if i < 0 || i as usize >= self.visible_list.len() {
                    return;
                }
                if !Arc::ptr_eq(&self.active, &self.visible_list) {
                    self.browser.set_catalog_queue(self.location.index() >= 0);
                    self.active = self.visible_list.clone();
                    self.queue.replace(self.active.len());
                    self.name.clone_from(&self.visible_name);
                    self.dirty = true;
                }
                self.resume = None;
                self.queue.select(i as usize);
                self.play(i as usize);
            }
            Command::Loaded(transfer, result) => {
                if transfer.cancelled() {
                    return;
                }
                match result {
                    Ok(loaded) => {
                        let Loaded {
                            input,
                            mut meta,
                            seekable,
                            book,
                            paused,
                        } = *loaded;
                        let error = self.player.start(input, paused).err();
                        self.opened();
                        if error.is_some() {
                            transfer.cancel();
                            self.transfer = None;
                        }
                        if error.is_none()
                            && let Some(book) = book
                            && let Some(i) = self.queue.current()
                            && let Some((lib, track)) = self.remote(i)
                        {
                            let titles: Vec<String> = book
                                .chapters
                                .iter()
                                .map(|c| format!("{}  ·  {}", clock(c.start as u64), c.title))
                                .collect();
                            self.reading = Some(Reading {
                                session: lib.session.clone(),
                                id: track.id.clone(),
                                saved: book.resume as u64,
                                book,
                            });
                            self.update(move |ui| {
                                let model: Vec<_> =
                                    titles.into_iter().map(SharedString::from).collect();
                                ui.set_chapters(model.as_slice().into());
                            });
                        }
                        meta.source_rate(self.player.sample_rate());
                        self.show_track(meta, seekable, error);
                        self.keep();
                    }
                    Err(e) => {
                        self.transfer = None;
                        self.update(move |ui| {
                            let mut view = ui.get_track();
                            view.format = Default::default();
                            ui.set_track(view);
                            ui.set_message(e.into());
                        });
                    }
                }
            }
            Command::Cover(transfer, image) => {
                self.update(move |ui| {
                    if !transfer.cancelled() {
                        let mut view = ui.get_track();
                        view.set_artwork(image);
                        ui.set_track(view);
                    }
                });
            }
            Command::Toggle => {
                if let Some(index) = self.queue.current()
                    && !self.active[index].provider.is_empty()
                {
                    if self.completed() {
                        self.play(index);
                        return;
                    }
                    if self.player.finished() || self.player.output_rate().is_none() {
                        if self.player.sample_rate() != 0 {
                            self.stream(index, Some(self.player.position()), false);
                        } else if self.transfer.is_none() {
                            self.play(index);
                        }
                        return;
                    }
                }
                if self.player.sample_rate() != 0 {
                    if let Err(e) = self.player.toggle() {
                        self.update(move |ui| ui.set_message(e.into()));
                    }
                    self.monitoring = self.player.playing();
                    if !self.monitoring {
                        self.keep();
                    }
                } else if let Some(index) = self.queue.current() {
                    self.play(index);
                } else {
                    self.dispatch(Command::Select(0));
                }
            }
            Command::Skip(delta) => {
                self.resume = None;
                self.advance(delta < 0, true);
            }
            Command::Seek(n) => {
                if let Some(duration) = self.player.duration() {
                    let seconds = f64::from(n.clamp(0., 1.)) * duration;
                    if let Some(index) = self.queue.current()
                        && !self.active[index].provider.is_empty()
                    {
                        if seconds >= duration {
                            self.advance(false, true);
                        } else {
                            self.stream(index, Some(seconds), !self.player.playing());
                        }
                    } else if let Err(e) = self.player.seek(seconds) {
                        self.update(move |ui| ui.set_message(e.into()));
                    }
                }
            }
            Command::Volume(v) => self.player.set_volume(v),
            Command::Mode(shuffle, repeat) => self.queue.mode(shuffle, repeat),
            Command::Deck(deck) => self.deck = deck,
            Command::Spectrum(enabled) => self.spectrum = enabled,
            Command::Visible(value) => self.visible = value,
            Command::Eq(bands, preamp) => self.player.set_eq(bands, preamp),
            Command::Finished | Command::Settings => (), // Check the current output below, including after a late wakeup.
            Command::Close => unreachable!(),
        }
    }

    fn tick(&mut self) {
        self.save_position(!self.monitoring);
        let pos = self.position();
        if self.monitoring && (pos - self.kept).abs() >= 30. {
            self.keep();
        }
        if !self.visible {
            return;
        }
        let chapter = self.reading.as_ref().map(|r| {
            r.book
                .chapters
                .partition_point(|c| c.start <= pos)
                .saturating_sub(1) as i32
        });
        let duration = self.duration().unwrap_or(0.);
        let progress = if duration > 0. {
            (pos / duration).min(1.) as f32
        } else {
            0.
        };
        let second = pos as u64;
        let time = (second != self.last_position).then(|| {
            (
                clock(second),
                format!("−{}", clock((duration - pos).ceil() as u64)),
            )
        });
        self.last_position = second;
        let rate = self.player.output_rate();
        let playing = self.player.playing();
        let spectrum = if self.spectrum {
            self.player.spectrum()
        } else {
            None
        };
        let [left, right] = if self.deck && playing {
            self.player.peaks().map(meter)
        } else {
            [0.; 2]
        };
        self.update(move |ui| {
            if let Some(index) = chapter
                && ui.get_chapter_index() != index
            {
                ui.set_chapter_index(index);
            }
            if let Some(rate) = rate
                && ui.get_rate() != rate as i32
            {
                ui.set_rate(rate as i32);
                ui.invoke_refresh_eq();
            }
            if let Some((elapsed, remaining)) = time {
                ui.set_elapsed(elapsed.into());
                ui.set_remaining(remaining.into());
            }
            ui.set_progress(progress);
            ui.set_playing(playing);
            ui.set_left(left);
            ui.set_right(right);
            if let Some(levels) = spectrum {
                let bars = ui.get_spectrum();
                for (i, level) in levels.into_iter().enumerate() {
                    bars.set_row_data(i, level);
                }
            }
        });
    }
}

#[test]
fn restored_track_waits_for_its_source_and_keeps_the_position() {
    let folder = tempfile::tempdir().unwrap();
    let open = || {
        let store = Arc::new(Store::open(folder.path().into()));
        let (positions, _) = mpsc::channel();
        Playback::new(
            Default::default(),
            Weak::new(),
            Cache::default(),
            Arc::default(),
            store,
            positions,
        )
    };
    let tracks = [
        file_entry(&folder.path().join("missing.flac")),
        Entry {
            provider: "Navidrome-1".into(),
            id: "42".into(),
            title: "Remote".into(),
            ..Default::default()
        },
    ];
    let first = open();
    first.store.save_queue("Mix", &tracks).unwrap();
    let position = Position {
        index: Some(1),
        seconds: 61.5,
    };
    first.store.save_position(position).unwrap();
    drop(first);

    let mut p = open();
    p.dispatch(Command::Restore);
    assert_eq!(p.active.as_slice(), tracks);
    assert_eq!((p.current_row(), p.position()), (1, 61.5));
    p.dispatch(Command::Toggle);
    assert_eq!(p.position(), 61.5, "The source is not connected yet");
    p.keep();
    assert_eq!(p.store.queue().unwrap().1, position);

    // Another track starts at its beginning.
    p.dispatch(Command::Skip(1));
    assert_eq!((p.current_row(), p.position()), (0, 0.));
    p.dispatch(Command::Select(1));
    assert_eq!((p.current_row(), p.position()), (1, 0.));
    p.keep();
    drop(p);
    let (queue, position) = open().store.queue().unwrap();
    assert_eq!((queue.name.as_str(), position.seconds), ("Mix", 0.));
}

fn meter(peak: f32) -> f32 {
    (1. + 20. * peak.log10() / 48.).clamp(0., 1.)
}

#[test]
fn stereo_meter_uses_dbfs() {
    assert_eq!(meter(0.), 0.);
    assert_eq!(meter(1.), 1.);
    assert!((meter(10f32.powf(-24. / 20.)) - 0.5).abs() < 1e-5);
}

pub fn start(
    ui: &PlayerWindow,
    cache: Cache,
    catalog: Arc<Catalog>,
    store: Arc<Store>,
) -> Arc<Sender<Command>> {
    let (tx, rx) = mpsc::channel();
    let tx = Arc::new(tx);
    let sender = Arc::downgrade(&tx);
    let weak = ui.as_weak();
    let volume = ui.get_volume();
    ui.set_spectrum(VecModel::from_slice(&[0.; 24]));
    let (positions, updates) = mpsc::channel::<(Session, String, f64, f64)>();
    let (flushed, done) = mpsc::channel();
    let warning = ui.as_weak();
    thread::spawn(move || {
        for (session, id, seconds, duration) in updates {
            if session.progress(&id, seconds, duration).is_err() {
                let _ = warning.upgrade_in_event_loop(|ui| {
                    ui.set_message("Could not save your listening position.".into())
                });
            }
        }
        let _ = flushed.send(());
    });
    let worker = thread::spawn(move || {
        let mut p = Playback::new(weak, sender, cache, catalog, store, positions);
        p.player.set_volume(volume);
        let wake = p.tx.clone();
        p.player.on_finished(move || {
            if let Some(tx) = wake.upgrade() {
                let _ = tx.send(Command::Finished);
            }
        });
        loop {
            let message = if p.monitoring && (p.visible || p.reading.is_some()) {
                let interval = if !p.visible {
                    15_000
                } else if p.deck {
                    100
                } else {
                    200
                };
                rx.recv_timeout(Duration::from_millis(interval))
            } else if p.store.unsaved() {
                // Collect slider movements into one write, then sleep again.
                rx.recv_timeout(Duration::from_secs(2))
            } else {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match message {
                Ok(Command::Close) | Err(RecvTimeoutError::Disconnected) => {
                    p.save_position(true);
                    p.keep();
                    if let Some(transfer) = p.transfer.take() {
                        transfer.cancel();
                    }
                    // Save progress on close with a bounded wait if the network is down.
                    drop(p.positions);
                    let _ = done.recv_timeout(Duration::from_millis(750));
                    break;
                }
                Ok(command) => p.dispatch(command),
                Err(RecvTimeoutError::Timeout) if !p.monitoring => {
                    let _ = p.store.flush();
                }
                Err(RecvTimeoutError::Timeout) => (),
            }
            if p.monitoring && p.player.finished() {
                p.monitoring = false;
                if p.transfer.as_ref().is_some_and(Transfer::failed) {
                    p.update(|ui| {
                        ui.set_message("Audio stream interrupted. Play the track again.".into())
                    });
                } else if p.player.device_failed() {
                    p.update(|ui| ui.set_message("Output device unavailable.".into()));
                } else {
                    p.advance(false, false);
                }
            }
            p.tick();
        }
    });
    let worker = std::cell::RefCell::new(Some(worker));
    ui.window().on_close_requested({
        let tx = tx.clone();
        move || {
            let _ = tx.send(Command::Close);
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
            slint::CloseRequestResponse::HideWindow
        }
    });
    tx
}
