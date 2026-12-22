use ferrodeck_audio::{Player, Prepared, cue};
use ferrodeck_cache::Cache;
use ferrodeck_core::{Lyrics, Queue, clock};
use ferrodeck_playlists::Track as Entry;
use ferrodeck_providers::browser::{
    Browser, Discovery, Hits, LibraryView, MediaLibrary, Search, Source,
};
use ferrodeck_providers::{
    Book, Gain, Local, Play, Radio, ServerPlaylist, Session, SharedQueue, Track, Transfer, Tune,
    cast, local_id, local_path,
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use crate::{
    CollectionState, LibraryPanel, LibraryTab, LyricLine, LyricsPanel, PlaybackOptions,
    PlayerWindow, RadioPanel, ResultRow, library,
    media::{Metadata, file_entry, local},
    offline::{self, Offline},
    shelf,
    state::{Loudness, Position, Store},
    system::{Controls, Now, Update},
};

/// Prepare the following track this long before the current one ends.
const LEAD: f64 = 15.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Sleep {
    #[default]
    Off,
    In(Duration),
    TrackEnd,
}

pub enum Command {
    Restore,
    /// Show the playing queue again after browsing.
    Queue,
    /// Wakes the worker to write changed settings.
    Settings,
    Files(Vec<PathBuf>),
    /// Folders with everything in them, and single files.
    Folder(Vec<PathBuf>),
    Scanned(Weak<()>, crate::folder::Scan),
    CancelFolder,
    Tags(Weak<()>, usize, Vec<Entry>),
    Connected(Vec<Source>, bool),
    /// The files of the music folders are known or have changed.
    Shelf,
    /// Look at the music folders again.
    Rescan,
    Refresh(String, LibraryTab),
    Refreshed(Discovery, String, LibraryTab),
    Search(i32, String, LibraryTab),
    More,
    Tab(LibraryTab),
    Order(i32),
    Navigate(Option<(i32, String, String)>),
    Results(Box<Search>, Result<(Hits, bool), String>, bool),
    Browse(&'static str, String),
    /// Show or leave out the radio stations.
    Radio(bool),
    Disconnect(&'static str, String),
    Playlist(String, Vec<Entry>, usize),
    ServerLists(Entry, i32),
    ServerSave(String, String, Option<ServerPlaylist>, String),
    Chapter(i32),
    Select(i32),
    Toggle,
    Play(bool),
    Skip(i32),
    Seek(f32),
    /// To a position in seconds.
    Jump(f64),
    #[cfg(any(windows, target_os = "macos"))]
    Step(f64),
    /// Put a visible row into the queue. It plays next or last.
    Enqueue(i32, bool),
    /// The same for an artist or album of a library.
    EnqueueGroup(i32, String, LibraryTab, bool),
    Queued(Vec<Entry>, bool),
    Remove(i32),
    Move(i32, i32),
    Empty,
    /// Copy a visible row, an artist or album, or the whole list from its server.
    Download(i32),
    DownloadGroup(i32, String, LibraryTab),
    DownloadList,
    Save(Session, Vec<Track>),
    CancelDownloads,
    RemoveDownload(i32),
    RemoveDownloadGroup(i32, String, LibraryTab),
    RemoveDownloads,
    Favorite(i32),
    Liked(String, String, bool, Result<(), String>),
    /// Play tracks that go well with this one.
    Similar(i32),
    Endless(bool),
    /// Tracks to go on with after this one.
    Further(Entry, Vec<Entry>),
    /// Play this list under this name.
    PlayAll(String, Vec<Entry>),
    /// Hand out the libraries to whoever asks.
    Libraries(Asking),
    ShowLyrics(bool),
    OnlineLyrics(bool),
    /// The track they belong to, and what was found.
    Lyrics(Entry, Option<Lyrics>),
    Headphones(Option<ferrodeck_audio::Correction>, bool),
    Loudness(Loudness),
    /// Where plays go, or nowhere.
    Scrobble(Option<Sender<(Tune, bool)>>),
    Quality(u32),
    Speed(f64),
    ShowWaveform(bool),
    /// Of a whole track.
    Waveform(usize, Vec<u8>),
    Crossfade(u32),
    /// Open the output at the rate of every track.
    Exact(bool),
    /// The application that shows the track in Discord.
    Discord(String),
    /// The tags of this file changed.
    Retagged(PathBuf),
    Report(bool),
    Share(bool),
    /// Go on with the queue of another device.
    TakeOver,
    TakenOver(Vec<Entry>, Position),
    /// Others like the artist on screen.
    Relatives,
    /// The best known songs of that artist, or a mix with similar ones.
    PlayArtist(bool),
    Device(String),
    Speaker(cast::Speaker),
    Sleep(Sleep),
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

type Asking = Box<dyn FnOnce(Vec<(MediaLibrary, Session)>) + Send>;

pub struct Catalog {
    pub rows: Mutex<Vec<Entry>>,
    pub playing: Mutex<Option<Entry>>,
    /// Favorites on their servers, by source and ID.
    pub liked: Mutex<HashSet<(String, String)>>,
    /// The music folders of this device.
    pub local: Arc<Local>,
    pub offline: Arc<Offline>,
    /// Missing until the user wants radio.
    pub radio: Mutex<Option<Arc<Radio>>>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            rows: Mutex::default(),
            playing: Mutex::default(),
            liked: Mutex::default(),
            local: Arc::new(Local::new(shelf::cover)),
            offline: Arc::default(),
            radio: Mutex::default(),
        }
    }
}

impl Catalog {
    fn like(&self, scope: &str, id: &str, favorite: bool) {
        let key = (scope.to_owned(), id.to_owned());
        let mut liked = self.liked.lock().unwrap();
        if favorite {
            liked.insert(key);
        } else {
            liked.remove(&key);
        }
    }

    pub fn likes(&self, track: &Entry) -> bool {
        if track.provider.is_empty() {
            return self.local.favorite(&track.path) == Some(true);
        }
        let key = (track.provider.clone(), track.id.clone());
        self.liked.lock().unwrap().contains(&key)
    }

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

pub fn entry(scope: &str, t: &Track) -> Entry {
    // Files of this device are known by their path.
    let path = scope.is_empty().then(|| local_path(&t.id)).flatten();
    Entry {
        provider: scope.into(),
        id: path
            .as_ref()
            .map_or_else(|| t.id.clone(), |_| String::new()),
        path: path.unwrap_or_default(),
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

/// Drawn if the whole track is on this device. A stream would have to load twice.
#[derive(Default)]
struct Waveform {
    on: bool,
    /// Counts the tracks. Work for an older one stops.
    track: Arc<AtomicUsize>,
}

/// One bar for two levels, around the middle of a field of 200 by 24.
fn wave_path(levels: &[u8]) -> String {
    use std::fmt::Write;
    let mut path = String::new();
    for (x, pair) in levels.chunks(2).enumerate() {
        let level = pair.iter().max().map_or(0., |l| f32::from(*l) / 255.);
        let half = 1. + level * 11.;
        let (x, top, height) = (x * 2, 12. - half, half * 2.);
        let _ = write!(path, "M{x} {top:.1}h1.2v{height:.1}h-1.2z");
    }
    path
}

/// Audiobooks have a speed of their own.
fn spoken(track: &Entry) -> bool {
    let book = |path: &str| {
        Path::new(path)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("m4b"))
    };
    source(track) == "Audiobookshelf" || (track.provider.is_empty() && book(&track.path))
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
    /// As the server just told it. Catalog pages may be older than a change.
    favorite: Option<bool>,
}

impl Loaded {
    /// Programs have no length, no details and nothing worth keeping.
    fn tune(session: &Session, station: &Track, transfer: &Transfer) -> Result<Box<Self>, String> {
        let stream = session.stream(&station.id, transfer.clone())?;
        let mut meta = Metadata::server(station, stream.mime(), None);
        meta.favorite = Some(station.favorite);
        Ok(Box::new(Self {
            input: Prepared::from_reader(stream, None, false, 0.)?,
            meta,
            seekable: false,
            book: None,
            paused: false,
            favorite: None,
        }))
    }

    fn prepare(
        session: &Session,
        track: &mut Track,
        incomplete: bool,
        transfer: &Transfer,
        start: Start,
        (cache, kbps): (&Cache, u32),
        previous: Option<Book>,
    ) -> Result<Box<Self>, String> {
        let (details, answer) = mpsc::channel();
        if incomplete {
            let (session, id) = (session.clone(), track.id.clone());
            thread::spawn(move || {
                let _ = details.send(session.details(&id));
            });
        }
        let book = previous.or_else(|| session.book(&track.id).ok().flatten());
        let start = match start {
            Start::At(seconds) => seconds,
            Start::Saved(seconds) => book.as_ref().map_or(seconds, |b| b.resume),
        };
        let ready = session
            .prepare(cache, &track.id, start, kbps, transfer)
            .map_err(|error| {
                if transfer.failed() {
                    "Audio stream interrupted. Play the track again.".to_string()
                } else {
                    error
                }
            })?;
        // Music comes first if the server takes its time with the details.
        let mut favorite = None;
        if incomplete
            && let Ok(Ok(Some(full))) = answer.recv_timeout(Duration::from_secs(1))
            && full.id == track.id
        {
            favorite = Some(full.favorite);
            *track = full;
        }
        let mut meta = Metadata::server(track, &ready.mime, ready.kbps);
        meta.favorite = session.favorites(&track.id).then_some(track.favorite);
        Ok(Box::new(Self {
            input: ready.input,
            meta,
            seekable: ready.seekable,
            book,
            paused: false,
            favorite,
        }))
    }
}

/// Where the last launch stopped. Nothing is opened before the user presses play.
struct Resume {
    index: usize,
    seconds: f64,
    duration: Option<f64>,
}

/// The track that follows without a gap.
struct Upcoming {
    transfer: Option<Transfer>,
    /// Missing while it loads and after a failure.
    track: Option<(Metadata, bool)>,
}

/// What the server knows about the current track.
struct Listening {
    /// Missing without a server, or if it should not know.
    session: Option<Session>,
    id: String,
    tune: Tune,
    started: u64,
    heard: Duration,
    length: f64,
    counted: bool,
    playing: bool,
    checked: Instant,
    told: Instant,
    /// Changed while it played. Jellyfin forgets that with the next report.
    liked: Option<bool>,
}

impl Listening {
    /// Half of a track or four minutes make a play, as for Last.fm.
    fn check(&mut self, playing: bool) -> Vec<Play> {
        let now = Instant::now();
        if self.playing {
            self.heard += now - self.checked;
        }
        self.checked = now;
        let mut news = Vec::new();
        let heard = self.heard.as_secs_f64();
        if !self.counted && (heard >= 240. || (self.length > 0. && heard >= self.length / 2.)) {
            self.counted = true;
            news.push(Play::Heard(self.started));
        }
        if playing != self.playing || (playing && now - self.told >= Duration::from_secs(30)) {
            self.playing = playing;
            self.told = now;
            news.push(if playing { Play::Playing } else { Play::Paused });
        }
        news
    }
}

pub enum Report {
    Position,
    Play(Play),
    Favorite(bool),
    /// The queue and the place in it.
    Queue(Vec<String>, usize),
}

type Reports = Sender<(Report, Session, String, f64, f64)>;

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
    /// Replaced to stop an earlier look at the music folders.
    shelf: Arc<()>,
    browser: Browser,
    location: library::Location,
    catalog: Arc<Catalog>,
    active: Arc<Vec<Entry>>,
    visible_list: Arc<Vec<Entry>>,
    reading: Option<Reading>,
    reports: Reports,
    scrobbles: Option<Sender<(Tune, bool)>>,
    discord: Option<Sender<crate::discord::Status>>,
    upcoming: Option<Upcoming>,
    /// The current track comes from a server and not from a file.
    streaming: bool,
    /// The sound goes to a speaker in the network.
    speaking: bool,
    listening: Option<Listening>,
    loudness: Loudness,
    quality: u32,
    speed: f64,
    waveform: Waveform,
    gain: Gain,
    crossfade: u32,
    endless: bool,
    /// The last track that the similar ones were looked up for.
    continued: Option<Entry>,
    report: bool,
    share: bool,
    /// What other devices know: the track, the second and the size of the queue.
    shared: (String, u64, usize),
    sleep: Sleep,
    sleep_at: Option<Instant>,
    controls: Controls,
    show_lyrics: bool,
    online_lyrics: bool,
    /// Of the current track, once asked for.
    lyrics: Option<(Entry, Option<Lyrics>)>,
    line: Option<usize>,
    now: Now,
    // The last state shown by the system: playing, position and when.
    shown: (bool, f64, Instant),
    art: usize,
    deck: bool,
    spectrum: bool,
    visible: bool,
    transfer: Option<Transfer>,
    last_position: u64,
    monitoring: bool,
}

/// The name of a track at its source.
fn key(track: &Entry) -> String {
    if track.provider.is_empty() {
        local_id(&track.path)
    } else {
        track.id.clone()
    }
}

fn same(a: &Entry, b: &Entry) -> bool {
    (&a.provider, &a.id, &a.path) == (&b.provider, &b.id, &b.path)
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
        reports: Reports,
    ) -> Self {
        let settings = store.settings();
        let mut player = Player::default();
        player.set_device(Some(settings.device).filter(|id| !id.is_empty()));
        player.set_exact(settings.exact);
        Self {
            controls: Controls::new(&ui, tx.clone()),
            upcoming: None,
            streaming: false,
            speaking: false,
            listening: None,
            loudness: settings.loudness,
            quality: settings.quality,
            speed: settings.speed,
            waveform: Waveform {
                on: settings.waveform,
                ..Default::default()
            },
            gain: Gain::default(),
            crossfade: settings.crossfade,
            endless: settings.endless,
            continued: None,
            report: settings.report,
            share: settings.share,
            shared: Default::default(),
            sleep: Sleep::Off,
            sleep_at: None,
            show_lyrics: settings.lyrics,
            online_lyrics: settings.online_lyrics,
            lyrics: None,
            line: None,
            now: Now::default(),
            shown: (false, 0., Instant::now()),
            art: 0,
            store,
            name: String::new(),
            visible_name: String::new(),
            dirty: false,
            kept: 0.,
            resume: None,
            ui,
            tx,
            player,
            queue: Queue::default(),
            files: Arc::default(),
            scan: Arc::default(),
            folder: None,
            shelf: Arc::default(),
            cache,
            catalog,
            active: Arc::default(),
            visible_list: Arc::default(),
            browser: Browser::default(),
            location: library::Location::new(-1, LibraryTab::None, String::new()),
            reading: None,
            reports,
            scrobbles: None,
            discord: crate::discord::start(&settings.discord),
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
        // The first file of a program may tell its own length.
        if self.live() {
            return None;
        }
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
                seconds: if self.completed() || self.live() {
                    0.
                } else {
                    self.position()
                },
            };
            let _ = self.store.save_position(position);
            self.share_queue();
        }
        if let Some(marks) = self.catalog.local.changed_marks() {
            let _ = self.store.save_marks(&marks);
        }
        self.keep_stations();
        let _ = self.store.flush();
        self.kept = self.position();
    }

    /// Other devices of the same account can go on from here.
    fn share_queue(&mut self) {
        if !self.share || self.resume.is_some() || self.player.sample_rate() == 0 {
            return;
        }
        let Some(track) = self.queue.current().and_then(|i| self.active.get(i)) else {
            return;
        };
        let session = (self.browser.sources().iter())
            .find(|s| s.matches_scope(&track.provider) && s.session.shares_queue())
            .map(|s| s.session.clone());
        let place = (key(track), self.position() as u64, self.active.len());
        // A device at rest must not replace what another one left since then.
        let (Some(session), true) = (session, self.shared != place) else {
            return;
        };
        let mut index = 0;
        let mut ids = Vec::new();
        for (i, other) in self.active.iter().enumerate() {
            if other.provider == track.provider {
                if Some(i) == self.queue.current() {
                    index = ids.len();
                }
                ids.push(other.id.clone());
            }
        }
        let _ = self.reports.send((
            Report::Queue(ids, index),
            session,
            String::new(),
            self.position(),
            0.,
        ));
        self.shared = place;
    }

    fn keep_stations(&self) {
        let radio = self.catalog.radio.lock().unwrap();
        if let Some(stations) = radio.as_ref().and_then(|r| r.changed()) {
            let _ = self.store.save_stations(&stations);
        }
    }

    /// Whether the current track is a radio station.
    fn live(&self) -> bool {
        let track = self.queue.current().and_then(|i| self.active.get(i));
        track.is_some_and(|t| source(t) == "Radio")
    }

    /// Stations tell what they play while they play it.
    fn show_program(&mut self) {
        let Some(title) = (self.transfer.as_ref())
            .filter(|_| self.monitoring)
            .and_then(Transfer::title)
            .filter(|title| !title.is_empty())
        else {
            return;
        };
        let Some(station) = self.queue.current().and_then(|i| self.active.get(i)) else {
            return;
        };
        self.now.title.clone_from(&title);
        self.now.artist.clone_from(&station.title);
        self.controls.send(Update::Track(self.now.clone()));
        self.tell_discord();
        let station = SharedString::from(&*station.title);
        self.update(move |ui| {
            let mut view = ui.get_track();
            view.title = title.into();
            view.artist = station;
            ui.set_track(view);
        });
    }

    fn restore(&mut self) {
        let Some((queue, position)) = self.store.queue() else {
            return;
        };
        self.take(queue.name, queue.tracks, position);
    }

    /// Show a queue that waits at its last position.
    fn take(&mut self, name: String, tracks: Vec<Entry>, position: Position) {
        self.active = Arc::new(tracks);
        self.name = name;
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
        let meta = match self.file(index) {
            Some(path) => self.describe(index, &path),
            None => Metadata::saved(track),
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
        let own = (self.location.library(&self.browser))
            .is_some_and(|l| l.provider.is_empty() || l.service == "Radio");
        self.update(move |ui| {
            let titles = captions(0, &list, -1).collect::<Vec<_>>();
            *catalog.rows.lock().unwrap() = list;
            ui.set_queue_name(if own {
                crate::tr(&ui, &source).into()
            } else {
                source
            });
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
        let changed = (self.listening.as_ref()).filter(|l| l.liked.is_some());
        for (scope, track) in hits.iter() {
            if !scope.is_empty() && changed.is_none_or(|l| l.id != track.id) {
                self.catalog.like(scope, &track.id, track.favorite);
            }
        }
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
        let current = self.current_row();
        self.update(move |ui| {
            ui.set_current(current);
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
        } else if self.active.iter().any(|t| t.provider.is_empty()) {
            // An edited queue holds its own copies.
            let tagged: HashMap<_, _> = rows.iter().map(|t| (t.path.as_str(), t)).collect();
            let shown = self.shows_queue();
            if shown {
                self.visible_list = Arc::default();
            }
            let mut changed = false;
            for track in Arc::make_mut(&mut self.active).iter_mut() {
                if track.provider.is_empty()
                    && let Some(tags) = tagged.get(track.path.as_str())
                    && track != *tags
                {
                    track.clone_from(tags);
                    changed = true;
                }
            }
            self.dirty |= changed;
            if shown {
                self.visible_list = self.active.clone();
                if changed {
                    self.show_edited();
                }
            }
        }
        if visible {
            self.visible_list = self.files.clone();
            self.publish_rows(start, rows);
        }
    }

    fn current_row(&self) -> i32 {
        if Arc::ptr_eq(&self.active, &self.visible_list) {
            return self.queue.current().map_or(-1, |i| i as i32);
        }
        let Some(playing) = self.queue.current().and_then(|i| self.active.get(i)) else {
            return -1;
        };
        (self.visible_list.iter())
            .position(|t| same(t, playing))
            .map_or(-1, |i| i as i32)
    }

    fn shows_queue(&self) -> bool {
        self.location.index() < 0 && Arc::ptr_eq(&self.active, &self.visible_list)
    }

    /// Replace the rows of the queue on screen without losing the scroll position.
    fn show_edited(&self) {
        let list = self.active.as_ref().clone();
        let catalog = self.catalog.clone();
        let current = self.current_row();
        self.update(move |ui| {
            let titles = ui.get_titles();
            if let Some(model) = titles.as_any().downcast_ref::<VecModel<ResultRow>>() {
                model.set_vec(captions(0, &list, -1).collect::<Vec<_>>());
            }
            *catalog.rows.lock().unwrap() = list;
            ui.set_current(current);
            ui.global::<CollectionState>().invoke_refresh_saved(false);
            let panel = ui.global::<LibraryPanel>();
            panel.set_focus_row(panel.get_wanted_row());
            panel.set_wanted_row(-1);
        });
    }

    /// Other lists that share the tracks of the queue stay as they are.
    fn edit(&mut self, change: impl FnOnce(&mut Vec<Entry>, &mut Queue)) {
        self.drop_next();
        let shown = self.shows_queue();
        if shown {
            self.visible_list = Arc::default();
        }
        change(Arc::make_mut(&mut self.active), &mut self.queue);
        self.dirty = true;
        if shown {
            self.visible_list = self.active.clone();
            self.show_edited();
        } else {
            let current = self.current_row();
            self.update(move |ui| ui.set_current(current));
        }
    }

    /// Copy tracks from the servers that are connected.
    fn download(&self, tracks: &[Entry]) {
        for source in self.browser.sources() {
            if source.scope.is_empty() || matches!(source.name, "Audiobookshelf" | "Radio") {
                continue;
            }
            let tracks: Vec<_> = (tracks.iter())
                .filter(|t| source.matches_scope(&t.provider))
                .filter_map(|t| Some(self.known(t)?.1))
                .collect();
            if !tracks.is_empty() {
                offline::download(
                    self.catalog.offline.clone(),
                    self.ui.clone(),
                    self.tx.clone(),
                    &source.session,
                    tracks,
                );
            }
        }
    }

    fn enqueue(&mut self, tracks: Vec<Entry>, next: bool) {
        if tracks.is_empty() {
            return;
        }
        let count = tracks.len();
        self.edit(|list, queue| {
            let at = match queue.current() {
                Some(current) if next => current + 1,
                None if next => 0,
                _ => list.len(),
            };
            list.splice(at..at, tracks);
            queue.insert(at, count, next);
        });
        self.keep();
        self.update(move |ui| {
            let text = crate::tr(&ui, "Added to the queue: %1");
            ui.set_message(text.replace("%1", &count.to_string()).into());
        });
    }

    fn remove(&mut self, index: usize) {
        if index >= self.active.len() {
            return;
        }
        let playing = self.player.playing() || self.transfer_pending();
        let mut current = false;
        self.edit(|list, queue| {
            list.remove(index);
            current = queue.remove(index);
        });
        if current {
            self.resume = None;
            let next = self.queue.advance(false, false);
            match next {
                Some(next) if playing => self.play(next),
                Some(next) => {
                    self.stop();
                    self.show_pending(self.active[next].clone());
                    let row = self.current_row();
                    self.update(move |ui| ui.set_current(row));
                }
                None => self.clear(),
            }
        }
        self.keep();
    }

    fn transfer_pending(&self) -> bool {
        self.transfer.is_some() && self.player.sample_rate() == 0
    }

    /// Forget the prepared track. If it can be heard already, it becomes the current one.
    fn drop_next(&mut self) {
        if self.upcoming.is_none() {
            return;
        }
        if self.player.cancel_next() {
            self.arrive();
        } else if let Some(Upcoming {
            transfer: Some(transfer),
            ..
        }) = self.upcoming.take()
        {
            transfer.cancel();
        }
    }

    /// Books keep their own position, so they start on their own.
    fn following(&self) -> Option<usize> {
        if self.reading.is_some() || self.live() || self.sleep == Sleep::TrackEnd {
            return None;
        }
        (self.queue.next())
            .filter(|&i| !matches!(source(&self.active[i]), "Audiobookshelf" | "Radio"))
            .filter(|&i| spoken(&self.active[i]) == self.is_spoken())
    }

    fn is_spoken(&self) -> bool {
        (self.queue.current()).is_some_and(|i| self.active.get(i).is_some_and(spoken))
    }

    fn set_pace(&mut self) {
        let spoken = self.is_spoken();
        self.player.set_speed(if spoken { self.speed } else { 1. });
        self.update(move |ui| ui.global::<PlaybackOptions>().set_spoken(spoken));
    }

    /// Look for the current track among the complete files.
    fn find_waveform(&mut self) {
        let index = self
            .queue
            .current()
            .filter(|_| self.waveform.on && !self.live());
        let Some(index) = index else { return };
        let track = &self.active[index];
        let (name, open): (String, Box<dyn FnOnce() -> Option<Prepared> + Send>) =
            if let Some(path) = self.file(index) {
                let size = cue::holder(&path).metadata().map_or(0, |m| m.len());
                let name = format!("{}\n{size}", path.display());
                let read = move || ferrodeck_audio::open_file(&path, 0.).ok();
                (name, Box::new(read))
            } else {
                let less = format!("{}\n{}", track.id, self.quality);
                let found = [&track.id, &less]
                    .into_iter()
                    .find_map(|id| self.cache.audio(&track.provider, id));
                let Some((file, size, _)) = found else { return };
                let read = move || Prepared::from_reader(file, Some(size), true, 0.).ok();
                (format!("{}\n{}", track.provider, track.id), Box::new(read))
            };
        let counter = self.waveform.track.clone();
        let current = counter.load(Relaxed);
        let (tx, cache) = (self.tx.clone(), self.cache.clone());
        thread::spawn(move || {
            let levels = cache.thumbnail("waveform", &name, 1, || {
                (open().and_then(|t| {
                    ferrodeck_audio::waveform(t, || counter.load(Relaxed) == current)
                }))
                .ok_or_else(String::new)
            });
            if let (Ok(levels), Some(tx)) = (levels, tx.upgrade()) {
                let _ = tx.send(Command::Waveform(current, levels));
            }
        });
    }

    fn drop_waveform(&mut self) {
        self.waveform.track.fetch_add(1, Relaxed);
        self.update(|ui| ui.global::<PlaybackOptions>().set_wave(Default::default()));
        self.find_waveform();
    }

    fn remaining(&self) -> Option<f64> {
        Some((self.player.duration()? - self.player.position()).max(0.))
    }

    fn prepare_next(&mut self) {
        if self.upcoming.is_some()
            || !self.monitoring
            || self.remaining().is_none_or(|left| left > LEAD)
        {
            return;
        }
        let Some(index) = self.following() else {
            self.look_further();
            return;
        };
        let mut next = Upcoming {
            transfer: None,
            track: None,
        };
        if let Some(path) = self.file(index) {
            let meta = self.describe(index, &path);
            let level = self.loudness.level(&meta.gain);
            if (self.player)
                .follow_file(&path, level, self.fade(index))
                .is_ok()
            {
                next.track = Some((meta, true));
            }
        } else if self.remote(index).is_some() {
            let transfer = Transfer::default();
            next.transfer = Some(transfer.clone());
            self.load(index, transfer, Start::At(0.), false, None);
        }
        self.upcoming = Some(next);
    }

    /// Find tracks like the last one before it ends.
    fn look_further(&mut self) {
        if !self.endless
            || self.reading.is_some()
            || self.live()
            || self.sleep == Sleep::TrackEnd
            || self.queue.next().is_some()
        {
            return;
        }
        let Some(track) = self.queue.current().map(|i| self.active[i].clone()) else {
            return;
        };
        if self.continued.as_ref() != Some(&track) {
            self.continued = Some(track.clone());
            self.similar(track, false, Command::Further);
        }
    }

    fn go_further(&mut self, track: &Entry, mut tracks: Vec<Entry>) {
        const MOST: usize = 25;
        if self.continued.as_ref() != Some(track) || self.queue.next().is_some() {
            return;
        }
        // A small library has nothing new after a while.
        if tracks
            .iter()
            .any(|t| !self.active.iter().any(|a| same(a, t)))
        {
            tracks.retain(|t| !self.active.iter().any(|a| same(a, t)));
        }
        tracks.truncate(MOST);
        let count = tracks.len();
        self.edit(|list, queue| {
            let at = list.len();
            list.extend(tracks);
            queue.insert(at, count, false);
        });
        self.keep();
        if self.player.finished() && !self.transfer_pending() {
            self.advance(false, false);
        }
    }

    /// Ask the source of a track for others like it.
    fn similar(&self, track: Entry, tell: bool, then: fn(Entry, Vec<Entry>) -> Command) {
        let sources = self.browser.sources();
        let mut source = sources.iter().find(|s| s.matches_scope(&track.provider));
        let mut id = key(&track);
        // Without the server, its copy on this device has relatives too.
        if source.is_none()
            && let Some(path) = self.catalog.offline.file(&track)
        {
            source = sources.iter().find(|s| s.scope.is_empty());
            id = local_id(&path.to_string_lossy());
        }
        let Some(source) = source else {
            return;
        };
        let (session, scope) = (source.session.clone(), source.scope.clone());
        let (tx, ui) = (self.tx.clone(), self.ui.clone());
        thread::spawn(move || match session.similar(&id) {
            Ok(found) if !found.is_empty() => {
                let tracks = found.iter().map(|t| entry(&scope, t)).collect();
                if let Some(tx) = tx.upgrade() {
                    let _ = tx.send(then(track, tracks));
                }
            }
            result if tell => {
                let text = result.err();
                let text = text.unwrap_or_else(|| "No similar tracks found.".into());
                let _ = ui.upgrade_in_event_loop(|ui| ui.set_message(text.into()));
            }
            _ => {}
        });
    }

    fn play_artist(&self, radio: bool) {
        let artist = self.location.artist().cloned();
        let library = self.location.library(&self.browser);
        let (Some((_, id, name)), Some(library)) = (artist, library) else {
            return;
        };
        let Ok(session) = self.browser.session(&library) else {
            return;
        };
        let (tx, ui) = (self.tx.clone(), self.ui.clone());
        thread::spawn(move || {
            let result = if radio {
                session.artist_radio(&library.id, &id, &name)
            } else {
                session.top_songs(&library.id, &id, &name)
            };
            match result {
                Ok(tracks) if !tracks.is_empty() => {
                    let scope = &library.provider;
                    let tracks = tracks.iter().map(|t| entry(scope, t)).collect();
                    if let Some(tx) = tx.upgrade() {
                        let _ = tx.send(Command::PlayAll(name, tracks));
                    }
                }
                result => {
                    let text = result.err().unwrap_or_else(|| "No results".into());
                    let _ = ui.upgrade_in_event_loop(|ui| ui.set_message(text.into()));
                }
            }
        });
    }

    /// Look for the newest queue on all servers.
    fn take_over(&self) {
        let sources: Vec<_> = (self.browser.sources().iter())
            .filter(|s| s.session.shares_queue())
            .map(|s| (s.scope.clone(), s.session.clone()))
            .collect();
        let (tx, ui) = (self.tx.clone(), self.ui.clone());
        thread::spawn(move || {
            let mut newest = None::<(String, SharedQueue)>;
            let mut text = "No other device has left a queue.".to_string();
            for (scope, session) in sources {
                match session.load_queue() {
                    Ok(Some(queue))
                        if (newest.as_ref()).is_none_or(|(_, n)| n.changed < queue.changed) =>
                    {
                        newest = Some((scope, queue));
                    }
                    Ok(_) => {}
                    Err(error) => text = error,
                }
            }
            if let Some((scope, queue)) = newest {
                let tracks = queue.tracks.iter().map(|t| entry(&scope, t)).collect();
                let position = Position {
                    index: Some(queue.index),
                    seconds: queue.seconds,
                };
                if let Some(tx) = tx.upgrade() {
                    let _ = tx.send(Command::TakenOver(tracks, position));
                }
            } else {
                let _ = ui.upgrade_in_event_loop(|ui| ui.set_message(text.into()));
            }
        });
    }

    /// Tracks of one album run into each other as they were made.
    fn fade(&self, next: usize) -> f32 {
        let album = |i: usize| {
            self.active
                .get(i)
                .map(|t| &t.album)
                .filter(|a| !a.is_empty())
        };
        let current = self.queue.current().and_then(album);
        if current.is_some() && current == album(next) {
            0.
        } else {
            self.crossfade as f32
        }
    }

    /// The following track is the current one from now on.
    fn arrive(&mut self) {
        let Some(next) = self.upcoming.take() else {
            return;
        };
        self.finish_listening(None);
        self.queue.advance(false, false);
        self.streaming = next.transfer.is_some();
        self.transfer = next.transfer;
        self.last_position = u64::MAX;
        if let Some((meta, seekable)) = next.track {
            self.update(|ui| ui.set_chapters(Default::default()));
            self.show_track(meta, seekable, None);
        }
        self.start_listening();
        self.keep();
    }

    fn start_listening(&mut self) {
        if self.listening.is_some() {
            return;
        }
        let Some(track) = self.queue.current().and_then(|i| self.active.get(i)) else {
            return;
        };
        if matches!(source(track), "Audiobookshelf" | "Radio") {
            return;
        }
        let source = (self.browser.sources().iter()).find(|s| s.matches_scope(&track.provider));
        let session = source.filter(|_| self.report).map(|s| s.session.clone());
        if session.is_none() && self.scrobbles.is_none() {
            return;
        }
        let started = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let now = Instant::now();
        let listening = Listening {
            session,
            id: key(track),
            tune: Tune {
                title: self.now.title.clone(),
                artist: self.now.artist.clone(),
                album: self.now.album.clone(),
                length: self.player.duration().unwrap_or(0.) as u32,
                started: started.as_ref().map_or(0, Duration::as_secs),
            },
            started: started.map_or(0, |d| d.as_millis() as u64),
            heard: Duration::ZERO,
            length: self.player.duration().unwrap_or(0.),
            counted: false,
            playing: self.player.playing(),
            checked: now,
            told: now,
            liked: None,
        };
        self.tell(
            &listening,
            Report::Play(Play::Started),
            self.player.position(),
        );
        self.listening = Some(listening);
    }

    fn tell(&self, listening: &Listening, report: Report, seconds: f64) {
        if let Some(scrobbles) = &self.scrobbles
            && let Report::Play(play @ (Play::Started | Play::Heard(_))) = &report
        {
            let _ = scrobbles.send((listening.tune.clone(), *play != Play::Started));
        }
        let Some(session) = listening.session.clone() else {
            return;
        };
        let _ = self.reports.send((
            report,
            session,
            listening.id.clone(),
            seconds,
            listening.length,
        ));
    }

    fn listen(&mut self) {
        let Some(mut listening) = self.listening.take() else {
            return;
        };
        listening.length = self.player.duration().unwrap_or(0.);
        for play in listening.check(self.player.playing()) {
            self.tell(&listening, Report::Play(play), self.player.position());
        }
        self.listening = Some(listening);
    }

    /// Without a position the track played to its end.
    fn finish_listening(&mut self, seconds: Option<f64>) {
        let Some(mut listening) = self.listening.take() else {
            return;
        };
        // The player may be at the next track already.
        for play in listening.check(false) {
            if let Play::Heard(_) = play {
                self.tell(&listening, Report::Play(play), listening.length);
            }
        }
        let end = seconds.unwrap_or(listening.length);
        self.tell(&listening, Report::Play(Play::Stopped), end);
        if let Some(favorite) = listening.liked {
            self.tell(&listening, Report::Favorite(favorite), end);
        }
    }

    fn remote(&self, index: usize) -> Option<(&Source, Track)> {
        self.known(self.active.get(index)?)
    }

    fn known(&self, t: &Entry) -> Option<(&Source, Track)> {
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
            let _ = self.reports.send((
                Report::Position,
                reading.session.clone(),
                reading.id.clone(),
                pos,
                duration,
            ));
        }
    }

    fn stop(&mut self) {
        if let Some(Upcoming {
            transfer: Some(transfer),
            ..
        }) = self.upcoming.take()
        {
            transfer.cancel();
        }
        self.finish_listening(Some(self.player.position()));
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
        self.now = Now::default();
        self.lyrics = None;
        self.controls.send(Update::Track(self.now.clone()));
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
        let Some(path) = self.file(index) else {
            self.stream(index, None, false);
            return;
        };
        self.stop();
        self.streaming = false;
        self.update(|ui| ui.set_chapters(Default::default()));
        let start = self.resume.as_ref().map_or(0., |r| r.seconds);
        let mut gain = Gain::default();
        if self.loudness != Loudness::Off
            && let Some(tags) = crate::tags::read(&path, false)
        {
            gain = tags.gain;
        }
        let level = self.loudness.level(&gain);
        self.set_pace();
        let error = self.player.open(&path, start, level).err();
        let meta = self.describe(index, &path);
        self.opened();
        let started = error.is_none();
        self.show_track(meta, true, error);
        if started {
            self.start_listening();
        }
        self.keep();
    }

    /// A file of this device, or the copy of a track from a server.
    fn file(&self, index: usize) -> Option<PathBuf> {
        let track = self.active.get(index)?;
        if track.provider.is_empty() {
            Some(PathBuf::from(&track.path))
        } else {
            self.catalog.offline.file(track)
        }
    }

    fn describe(&self, index: usize, path: &Path) -> Metadata {
        let track = &self.active[index];
        let mut meta = if cue::holder(path).exists() {
            Metadata::read(path)
        } else {
            Metadata::saved(track)
        };
        if track.provider.is_empty() {
            meta.favorite = self.catalog.local.favorite(&track.path);
        } else {
            // The server may know more than the file.
            for (tag, known) in [
                (&mut meta.title, &track.title),
                (&mut meta.artist, &track.artist),
                (&mut meta.album, &track.album),
            ] {
                if !known.is_empty() {
                    tag.clone_from(known);
                }
            }
            let source = (self.browser.sources().iter()).find(|s| s.matches_scope(&track.provider));
            meta.favorite = source
                .filter(|s| s.session.favorites(&track.id))
                .map(|_| self.catalog.likes(track));
        }
        meta
    }

    /// Keep the saved position for another attempt if the track did not open.
    fn opened(&mut self) {
        if self.player.sample_rate() != 0 {
            self.resume = None;
        }
    }

    fn stream(&mut self, index: usize, seconds: Option<f64>, paused: bool) {
        let previous = seconds.and_then(|_| self.reading.as_ref().map(|r| r.book.clone()));
        // Another position belongs to the same play.
        let listening = self.listening.take_if(|_| seconds.is_some());
        // A restored track stays on screen until its source is back.
        if self.resume.is_none() || self.remote(index).is_some() {
            self.stop();
            self.show_pending(self.active[index].clone());
        }
        if self.remote(index).is_none() {
            self.update(|ui| ui.set_message("Connect the source or match the track again.".into()));
            return;
        }
        self.listening = listening;
        self.streaming = true;
        let start = seconds.map_or_else(
            || Start::Saved(self.resume.as_ref().map_or(0., |r| r.seconds)),
            Start::At,
        );
        let row = self.current_row();
        let transfer = Transfer::default();
        self.transfer = Some(transfer.clone());
        self.update(move |ui| {
            ui.set_current(row);
            let mut view = ui.get_track();
            view.format = crate::tr(&ui, "Loading track…").into();
            ui.set_track(view);
        });
        self.load(index, transfer, start, paused, previous);
    }

    fn load(
        &self,
        index: usize,
        transfer: Transfer,
        start: Start,
        paused: bool,
        previous: Option<Book>,
    ) {
        let Some((lib, mut track)) = self.remote(index) else {
            return;
        };
        let session = lib.session.clone();
        // Plex lists tracks without their loudness.
        let incomplete = lib.track(&track.id).is_none()
            || (self.loudness != Loudness::Off && lib.name == "Plex");
        let (cache, kbps) = (self.cache.clone(), self.quality);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let mut result = if session.is_live() {
                Loaded::tune(&session, &track, &transfer)
            } else {
                Loaded::prepare(
                    &session,
                    &mut track,
                    incomplete,
                    &transfer,
                    start,
                    (&cache, kbps),
                    previous,
                )
            };
            if let Ok(loaded) = &mut result {
                loaded.paused = paused;
            }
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
        self.gain = meta.gain;
        self.now = Now {
            title: meta.title.clone(),
            artist: meta.artist.clone(),
            album: meta.album.clone(),
            seconds: self.duration(),
            art: None,
        };
        if let Some(image) = &meta.art {
            self.now.art = self.store_art(image);
        }
        self.controls.send(Update::Track(self.now.clone()));
        self.tell_discord();
        self.find_lyrics();
        self.drop_waveform();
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

    /// Look for the words of the current track while they are on screen.
    fn find_lyrics(&mut self) {
        let track = self.queue.current().and_then(|i| self.active.get(i));
        let Some(track) = track.filter(|_| self.show_lyrics).cloned() else {
            return;
        };
        if (self.lyrics.as_ref()).is_some_and(|(known, _)| same(known, &track)) {
            return;
        }
        self.lyrics = Some((track.clone(), None));
        self.show_words(None, true);
        let session = (self.browser.sources().iter())
            .find(|s| !s.scope.is_empty() && s.matches_scope(&track.provider))
            .map(|s| s.session.clone());
        let file = self.queue.current().and_then(|i| self.file(i));
        let online = self.online_lyrics && !self.live();
        let seconds = self.duration().unwrap_or(0.);
        // The tags know more than the name of the file.
        let names = Entry {
            title: self.now.title.clone(),
            artist: self.now.artist.clone(),
            album: self.now.album.clone(),
            ..Entry::default()
        };
        let (tx, cache) = (self.tx.clone(), self.cache.clone());
        thread::spawn(move || {
            let mut found = (file.and_then(|path| crate::tags::lyrics(&path))).or_else(|| {
                session.and_then(|s| s.lyrics(&track.id, &names.artist, &names.title).ok()?)
            });
            if found.is_none() && online && !names.title.is_empty() && !names.artist.is_empty() {
                let id = format!("{}\n{}\n{seconds:.0}", names.artist, names.title);
                let text = cache.thumbnail("lrclib", &id, 1, || {
                    ferrodeck_providers::find_lyrics(
                        &names.title,
                        &names.artist,
                        &names.album,
                        seconds,
                    )
                    .map(|text| text.unwrap_or_else(|| "\n".into()).into_bytes())
                });
                found = (text.ok())
                    .map(|text| Lyrics::parse(&String::from_utf8_lossy(&text)))
                    .filter(|lyrics| !lyrics.is_empty());
            }
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(Command::Lyrics(track, found));
            }
        });
    }

    fn show_words(&mut self, lyrics: Option<&Lyrics>, loading: bool) {
        self.line = None;
        let synced = lyrics.is_some_and(|l| l.synced);
        let lines = lyrics.map_or(&[][..], |l| &l.lines).iter();
        let lines: Vec<_> = lines
            .map(|(seconds, text)| LyricLine {
                seconds: *seconds as f32,
                text: text.into(),
            })
            .collect();
        self.update(move |ui| {
            let panel = ui.global::<LyricsPanel>();
            panel.set_line(-1);
            panel.set_synced(synced);
            panel.set_loading(loading);
            panel.set_lines(lines.as_slice().into());
        });
    }

    fn follow_lyrics(&mut self, position: f64) {
        if !self.show_lyrics {
            return;
        }
        let words = self.lyrics.as_ref().and_then(|(_, l)| l.as_ref());
        // Eyes need a moment to find the line.
        let line = words.and_then(|l| l.line(position + 0.1));
        if line != self.line {
            self.line = line;
            self.update(move |ui| {
                let line = line.map_or(-1, |i| i as i32);
                ui.global::<LyricsPanel>().set_line(line);
            });
        }
    }

    /// A picture for the player shown by the system. A new name makes it load again.
    fn store_art(&mut self, image: &image::RgbaImage) -> Option<PathBuf> {
        self.art ^= 1;
        self.store.save_art(self.art, image)
    }

    /// Tell the system about every change it cannot count on by itself.
    fn show_state(&mut self) {
        let (playing, position) = (self.player.playing(), self.position());
        let (was, last, at) = self.shown;
        let pace = if self.is_spoken() { self.speed } else { 1. };
        let expected = last
            + if was {
                at.elapsed().as_secs_f64() * pace
            } else {
                0.
            };
        let jumped = (position - expected).abs() > 1.;
        if playing != was || jumped {
            self.shown = (playing, position, Instant::now());
            self.controls.send(Update::State(playing, position, jumped));
            self.tell_discord();
        }
    }

    fn tell_discord(&self) {
        if let Some(discord) = &self.discord {
            let playing = self.player.playing();
            let _ = discord.send(playing.then(|| (self.now.clone(), self.position())));
        }
    }

    fn retagged(&mut self, path: &Path) {
        let track = local(path);
        let same = |t: &Entry| t.provider.is_empty() && t.path == track.path;
        if let Some(index) = self.files.iter().position(same) {
            self.file_tags(index, vec![track.clone()]);
        } else if self.active.iter().any(same) {
            self.edit(|list, _| {
                for old in list.iter_mut().filter(|t| same(t)) {
                    old.clone_from(&track);
                }
            });
        }
        if (self.queue.current().and_then(|i| self.active.get(i))).is_some_and(same) {
            self.now.title.clone_from(&track.title);
            self.now.artist.clone_from(&track.artist);
            self.now.album.clone_from(&track.album);
            self.controls.send(Update::Track(self.now.clone()));
            self.tell_discord();
            self.update(move |ui| {
                let mut view = ui.get_track();
                view.title = track.title.into();
                view.artist = track.artist.into();
                view.album = track.album.into();
                ui.set_track(view);
            });
        }
        self.dispatch(Command::Rescan);
    }

    fn advance(&mut self, backwards: bool, manual: bool) {
        if !manual && self.sleep == Sleep::TrackEnd {
            self.wake_up();
            return;
        }
        if let Some(index) = self.queue.advance(backwards, manual) {
            self.play(index);
        } else if !manual {
            self.look_further();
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
        let view = location.view();
        let order = location.order;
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
        let sessions = if !more && !view.is_tracks() {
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
        let artist = location.artist().is_some();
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
            panel.set_order(order);
            panel.set_parent_title(title.into());
            panel.set_artist(artist);
            panel.set_related(view == LibraryView::Relatives);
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

    /// Every folder that belongs to the library of this device.
    fn shelves(&self) -> Vec<PathBuf> {
        let mut folders = self.store.settings().folders;
        folders.extend(self.catalog.offline.folder());
        folders
    }

    /// The tracks of an artist or album, once its library has told them.
    fn collect(
        &self,
        index: i32,
        id: String,
        tab: LibraryTab,
        then: impl FnOnce(&str, Session, Vec<Track>) -> Command + Send + 'static,
    ) {
        let libraries = self.browser.libraries();
        let Some((library, session)) = libraries
            .get((index - 1) as usize)
            .and_then(|l| Some((l.clone(), self.browser.session(l).ok()?)))
        else {
            return;
        };
        let (tx, ui) = (self.tx.clone(), self.ui.clone());
        thread::spawn(move || {
            let view = match tab {
                LibraryTab::Artists => LibraryView::Artists,
                LibraryTab::Playlists => LibraryView::Playlists,
                _ => LibraryView::Albums,
            };
            match session.collect(&library.id, &id, view) {
                Ok(tracks) => {
                    if let Some(tx) = tx.upgrade() {
                        let _ = tx.send(then(&library.provider, session, tracks));
                    }
                }
                Err(error) => {
                    let _ = ui.upgrade_in_event_loop(|ui| ui.set_message(error.into()));
                }
            }
        });
    }

    fn rescan(&mut self) {
        self.shelf = Arc::default();
        shelf::rescan(
            self.ui.clone(),
            self.tx.clone(),
            self.store.clone(),
            self.catalog.local.clone(),
            self.shelves(),
            Arc::downgrade(&self.shelf),
        );
    }

    fn show_libraries(&self) {
        let libraries = self.browser.libraries();
        let has = |name: &str| self.browser.sources().iter().any(|s| s.name == name);
        let radio = has("Radio");
        let servers = (self.browser.sources().iter())
            .any(|s| !matches!(s.name, "Local" | "Radio" | "Audiobookshelf"));
        let shared = (self.browser.sources().iter()).any(|s| s.session.shares_queue());
        self.update(move |ui| {
            ui.global::<RadioPanel>().set_on(radio);
            ui.global::<LibraryPanel>().set_has_servers(servers);
            ui.global::<LibraryPanel>().set_shared(shared);
            let services = libraries.iter().map(|l| SharedString::from(&*l.service));
            let services: Vec<_> = std::iter::once(SharedString::new())
                .chain(services)
                .collect();
            (ui.global::<LibraryPanel>()).set_services(services.as_slice().into());
            let names: Vec<crate::ResultRow> = libraries
                .into_iter()
                .map(|l| {
                    let own = l.provider.is_empty() || l.service == "Radio";
                    crate::ResultRow {
                        detail: if l.name == l.service || l.provider.is_empty() {
                            Default::default()
                        } else {
                            l.service.into()
                        },
                        title: if own {
                            crate::tr(&ui, &l.name).into()
                        } else {
                            l.name.into()
                        },
                        ..Default::default()
                    }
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
            Command::Folder(paths) => {
                let live = Arc::downgrade(self.folder.insert(Arc::new(())));
                let tx = self.tx.clone();
                self.update(|ui| ui.set_scanning_folder(true));
                thread::spawn(move || {
                    let result = crate::folder::scan_all(&paths, &live);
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
            Command::Files(mut paths) => {
                if paths.is_empty() {
                    return;
                }
                crate::folder::divide(&mut paths);
                if paths.is_empty() {
                    self.update(|ui| ui.set_message(crate::folder::EMPTY.into()));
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
                // The words of a restored track wait for its server.
                if self.lyrics.take_if(|(_, l)| l.is_none()).is_some() {
                    self.find_lyrics();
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
            Command::Shelf => {
                let known = self.browser.sources().iter().any(|s| s.name == "Local");
                if !known {
                    let session = Session::local(self.catalog.local.clone());
                    if let Ok(source) = Source::connect("Local", session) {
                        self.dispatch(Command::Connected(vec![source], false));
                    }
                    self.rescan();
                } else if self.location.index() >= 0 {
                    self.search(self.location.clone(), false);
                }
            }
            Command::Rescan => {
                if !self.shelves().is_empty() {
                    if self.browser.sources().iter().any(|s| s.name == "Local") {
                        self.rescan();
                    } else {
                        // Adds the source, which starts the scan.
                        self.dispatch(Command::Shelf);
                    }
                    return;
                }
                self.shelf = Arc::default();
                self.catalog.local.set(Vec::new());
                let _ = self.store.save_library(&[]);
                shelf::show(&self.ui, &self.store, 0, false);
                self.browser.remove("Local");
                self.show_libraries();
                if self.location.index() >= 0 {
                    if self.browser.sources().is_empty() {
                        self.browse("", self.files.clone());
                    } else {
                        self.dispatch(Command::Search(0, String::new(), LibraryTab::None));
                    }
                }
            }
            Command::Radio(on) => {
                self.store.edit(|s| s.radio = on);
                if !on {
                    self.keep_stations();
                    self.dispatch(Command::Disconnect("Radio", String::new()));
                    return;
                }
                if !self.browser.sources().iter().any(|s| s.name == "Radio") {
                    let stations = self.store.stations();
                    let radio = Radio::new(stations.clone()).map(Arc::new);
                    let source = radio.and_then(|radio| {
                        *self.catalog.radio.lock().unwrap() = Some(radio.clone());
                        Source::connect("Radio", Session::radio(radio))
                    });
                    match source {
                        Ok(source) => {
                            for station in &stations {
                                self.catalog.like(&source.scope, &station.url, true);
                            }
                            self.dispatch(Command::Connected(vec![source], false));
                        }
                        Err(error) => self.update(|ui| ui.set_message(error.into())),
                    }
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
                if self.browser.sources().iter().any(|s| s.name == "Local") {
                    self.rescan();
                }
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
            Command::Order(order) => {
                let index = self.location.index();
                let mut next = library::Location::new(index, LibraryTab::Albums, String::new());
                next.order = order;
                self.search(next, false);
            }
            Command::Navigate(item) => {
                let mut next = self.location.clone();
                if next.navigate(item) {
                    self.search(next, false);
                }
            }
            Command::Exact(on) => self.change_output(|player| player.set_exact(on)),
            Command::Discord(id) => {
                self.discord = crate::discord::start(&id);
                self.tell_discord();
            }
            Command::Retagged(path) => self.retagged(&path),
            Command::Relatives => {
                let mut next = self.location.clone();
                if next.relate() {
                    self.search(next, false);
                }
            }
            Command::PlayArtist(radio) => self.play_artist(radio),
            Command::Share(on) => {
                self.share = on;
                self.share_queue();
            }
            Command::TakeOver => self.take_over(),
            Command::TakenOver(tracks, position) => {
                self.clear();
                self.dirty = true;
                self.take(String::new(), tracks, position);
                self.dispatch(Command::Toggle);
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
                if !self.location.view().is_tracks() {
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
                    } else if self.catalog.offline.file(&t).is_some()
                        || self.browser.sources().iter().any(|lib| {
                            lib.matches_scope(&t.provider)
                                && (lib.track(&t.id).is_some()
                                    || lib.session.saved_track(&t.provider, &t.id).is_some())
                        })
                    {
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
                if self.is_upcoming(&transfer) {
                    if let Ok(loaded) = result {
                        self.follow(*loaded);
                    }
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
                            favorite,
                        } = *loaded;
                        let level = self.loudness.level(&meta.gain);
                        self.set_pace();
                        let error = self.player.start(input.with_gain(level), paused).err();
                        if let Some(index) = self.queue.current() {
                            self.show_favorite(index, favorite, &mut meta);
                        }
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
                        let started = error.is_none();
                        self.show_track(meta, seekable, error);
                        if started {
                            self.start_listening();
                        }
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
                if transfer.cancelled() {
                    return;
                }
                if self.is_upcoming(&transfer) {
                    if let Some((meta, _)) = self.upcoming.as_mut().and_then(|u| u.track.as_mut()) {
                        meta.art = Some(image);
                    }
                    return;
                }
                self.now.art = self.store_art(&image);
                self.controls.send(Update::Track(self.now.clone()));
                self.update(move |ui| {
                    if !transfer.cancelled() {
                        let mut view = ui.get_track();
                        view.set_artwork(image);
                        ui.set_track(view);
                    }
                });
            }
            Command::Toggle if self.live() => {
                // A pause would only collect what is on the air now.
                if self.player.playing() || self.transfer_pending() {
                    self.stop();
                } else if let Some(index) = self.queue.current() {
                    self.play(index);
                }
            }
            Command::Toggle => {
                if let Some(index) = self.queue.current()
                    && self.streaming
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
                } else if !self.active.is_empty() {
                    self.advance(false, true);
                } else {
                    self.dispatch(Command::Select(0));
                }
            }
            Command::Play(on) => {
                if on != self.player.playing() {
                    self.dispatch(Command::Toggle);
                }
            }
            Command::Jump(seconds) => {
                if let Some(duration) = self.player.duration().filter(|d| *d > 0.) {
                    self.dispatch(Command::Seek((seconds / duration) as f32));
                }
            }
            #[cfg(any(windows, target_os = "macos"))]
            Command::Step(by) => self.dispatch(Command::Jump(self.player.position() + by)),
            Command::Enqueue(row, next) => {
                if let Some(track) = self.visible_list.get(row as usize).cloned() {
                    self.enqueue(vec![track], next);
                }
            }
            Command::EnqueueGroup(index, id, tab, next) => {
                self.collect(index, id, tab, move |scope, _, tracks| {
                    Command::Queued(tracks.iter().map(|t| entry(scope, t)).collect(), next)
                });
            }
            Command::Download(row) => {
                if let Some(track) = self.catalog.track(row) {
                    self.download(&[track]);
                }
            }
            Command::DownloadList => self.download(&self.visible_list),
            Command::DownloadGroup(index, id, tab) => {
                self.collect(index, id, tab, |_, session, tracks| {
                    Command::Save(session, tracks)
                });
            }
            Command::Save(session, tracks) => offline::download(
                self.catalog.offline.clone(),
                self.ui.clone(),
                self.tx.clone(),
                &session,
                tracks,
            ),
            Command::CancelDownloads => {
                self.catalog.offline.cancel();
                offline::show(&self.ui, &self.catalog.offline);
            }
            Command::RemoveDownload(row) => {
                if let Some(track) = self.catalog.track(row) {
                    offline::remove(&self.catalog.offline, &self.ui, Some(&[track]));
                    self.dispatch(Command::Rescan);
                }
            }
            Command::RemoveDownloadGroup(index, id, tab) => {
                let (offline, ui) = (self.catalog.offline.clone(), self.ui.clone());
                self.collect(index, id, tab, move |scope, _, tracks| {
                    let tracks: Vec<_> = tracks.iter().map(|t| entry(scope, t)).collect();
                    offline::remove(&offline, &ui, Some(&tracks));
                    Command::Rescan
                });
            }
            Command::RemoveDownloads => {
                offline::remove(&self.catalog.offline, &self.ui, None);
                self.dispatch(Command::Rescan);
            }
            Command::Queued(tracks, next) => self.enqueue(tracks, next),
            Command::Remove(index) => {
                if self.shows_queue() {
                    self.remove(index as usize);
                }
            }
            Command::Move(from, to) => {
                let (from, to) = (from as usize, to as usize);
                let size = self.active.len();
                if self.shows_queue() && from < size && to < size && from != to {
                    self.edit(|list, queue| {
                        let track = list.remove(from);
                        list.insert(to, track);
                        queue.relocate(from, to);
                    });
                    self.keep();
                }
            }
            Command::Empty => {
                let shown = self.shows_queue();
                self.clear();
                self.queue.replace(0);
                self.active = Arc::default();
                self.name.clear();
                self.resume = None;
                self.dirty = true;
                self.keep();
                if shown {
                    self.browse("", self.active.clone());
                }
            }
            Command::Favorite(row) => {
                let Some(track) = self.catalog.track(row) else {
                    return;
                };
                let session = (self.browser.sources().iter())
                    .find(|s| s.matches_scope(&track.provider))
                    .map(|s| s.session.clone());
                let favorite = !self.catalog.likes(&track);
                let tx = self.tx.clone();
                thread::spawn(move || {
                    let result = session
                        .ok_or_else(|| "This action is unavailable.".to_string())
                        .and_then(|s| s.set_favorite(&key(&track), favorite));
                    if let Some(tx) = tx.upgrade() {
                        let id = key(&track);
                        let _ = tx.send(Command::Liked(track.provider, id, favorite, result));
                    }
                });
            }
            Command::Liked(scope, id, favorite, result) => {
                if let Err(error) = result {
                    self.update(move |ui| ui.set_message(error.into()));
                    return;
                }
                if !scope.is_empty() {
                    self.catalog.like(&scope, &id, favorite);
                }
                if let Some(listening) = &mut self.listening
                    && listening.id == id
                    && listening
                        .session
                        .as_ref()
                        .is_some_and(|s| s.cache_scope() == scope)
                {
                    listening.liked = Some(favorite);
                }
                let playing = (self.queue.current().and_then(|i| self.active.get(i)))
                    .is_some_and(|t| t.provider == scope && key(t) == id);
                self.update(move |ui| {
                    if playing {
                        let mut view = ui.get_track();
                        view.favorite = favorite;
                        ui.set_track(view);
                    }
                    ui.set_message(
                        if favorite {
                            "Added to favorites."
                        } else {
                            "Removed from favorites."
                        }
                        .into(),
                    );
                });
            }
            Command::Similar(row) => {
                if let Some(track) = self.catalog.track(row) {
                    self.similar(track, true, |track, mut tracks| {
                        let name = track.title.clone();
                        tracks.insert(0, track);
                        Command::PlayAll(name, tracks)
                    });
                }
            }
            Command::Endless(on) => {
                self.endless = on;
                self.continued = None;
            }
            Command::Further(track, tracks) => self.go_further(&track, tracks),
            Command::Libraries(then) => {
                let sources = self.browser.sources().iter();
                then(
                    (sources.flat_map(|s| s.libraries().map(|l| (l, s.session.clone())))).collect(),
                );
            }
            Command::PlayAll(name, tracks) => {
                self.browse(&name, Arc::new(tracks));
                self.dispatch(Command::Select(0));
            }
            Command::ShowLyrics(on) => {
                self.show_lyrics = on;
                self.find_lyrics();
            }
            Command::OnlineLyrics(on) => {
                self.online_lyrics = on;
                if on && self.lyrics.as_ref().is_some_and(|(_, l)| l.is_none()) {
                    self.lyrics = None;
                    self.find_lyrics();
                }
            }
            Command::Lyrics(track, found) => {
                if !(self.lyrics.as_ref()).is_some_and(|(known, _)| same(known, &track)) {
                    return;
                }
                self.show_words(found.as_ref(), false);
                self.lyrics = Some((track, found));
            }
            Command::Scrobble(to) => {
                self.scrobbles = to;
                if self.player.playing() {
                    self.start_listening();
                }
            }
            Command::Speed(speed) => {
                self.speed = speed;
                if let Some(index) = self.queue.current()
                    && self.is_spoken()
                {
                    self.drop_next();
                    self.set_pace();
                    let position = self.player.position();
                    if self.streaming {
                        self.stream(index, Some(position), !self.player.playing());
                    } else {
                        let _ = self.player.seek(position);
                    }
                }
            }
            Command::ShowWaveform(on) => {
                self.waveform.on = on;
                self.drop_waveform();
            }
            Command::Waveform(track, levels) => {
                if track == self.waveform.track.load(Relaxed) {
                    let path = wave_path(&levels);
                    self.update(move |ui| ui.global::<PlaybackOptions>().set_wave(path.into()));
                }
            }
            Command::Loudness(mode) => {
                self.drop_next();
                self.loudness = mode;
                self.player.set_gain(mode.level(&self.gain));
            }
            // The current track goes on as it is.
            Command::Quality(kbps) => {
                self.drop_next();
                self.quality = kbps;
            }
            Command::Crossfade(seconds) => {
                self.drop_next();
                self.crossfade = seconds;
            }
            Command::Report(on) => {
                self.report = on;
                if on {
                    if self.player.playing() {
                        self.start_listening();
                    }
                } else if let Some(mut listening) = self.listening.take() {
                    let position = self.player.position();
                    self.tell(&listening, Report::Play(Play::Stopped), position);
                    listening.session = None;
                    self.listening = self.scrobbles.is_some().then_some(listening);
                }
            }
            Command::Device(id) => {
                self.speaking = false;
                self.change_output(|player| {
                    player.set_speaker(None);
                    player.set_device(Some(id).filter(|id| !id.is_empty()));
                });
            }
            Command::Speaker(speaker) => match crate::cast::Output::new(speaker) {
                Ok(output) => {
                    self.speaking = true;
                    self.change_output(|player| player.set_speaker(Some(Arc::new(output))));
                }
                Err(error) => self.update(move |ui| ui.set_message(error.to_string().into())),
            },
            Command::Sleep(sleep) => {
                self.drop_next();
                self.sleep = sleep;
                self.sleep_at = match sleep {
                    Sleep::In(time) => Some(Instant::now() + time),
                    _ => None,
                };
            }
            Command::Skip(delta) => {
                self.resume = None;
                self.advance(delta < 0, true);
            }
            Command::Seek(n) => {
                if let Some(duration) = self.player.duration().filter(|_| !self.live()) {
                    let seconds = f64::from(n.clamp(0., 1.)) * duration;
                    if let Some(index) = self.queue.current()
                        && self.streaming
                    {
                        if seconds >= duration {
                            self.advance(false, true);
                        } else {
                            self.stream(index, Some(seconds), !self.player.playing());
                        }
                    } else {
                        if let Err(e) = self.player.seek(seconds) {
                            self.update(move |ui| ui.set_message(e.into()));
                        }
                        if !self.player.has_next() {
                            self.upcoming = None;
                        }
                    }
                }
            }
            Command::Volume(v) => {
                self.player.set_volume(v);
                self.controls.send(Update::Volume(v));
            }
            Command::Mode(shuffle, repeat) => {
                self.drop_next();
                self.queue.mode(shuffle, repeat);
            }
            Command::Deck(deck) => self.deck = deck,
            Command::Spectrum(enabled) => self.spectrum = enabled,
            Command::Visible(value) => self.visible = value,
            Command::Eq(bands, preamp) => self.player.set_eq(bands, preamp),
            Command::Headphones(correction, crossfeed) => {
                self.player.set_headphones(correction, crossfeed);
            }
            Command::Finished | Command::Settings => (), // Check the current output below, including after a late wakeup.
            Command::Close => unreachable!(),
        }
    }

    fn is_upcoming(&self, transfer: &Transfer) -> bool {
        (self.upcoming.as_ref())
            .and_then(|u| u.transfer.as_ref())
            .is_some_and(|t| t.same(transfer))
    }

    fn follow(&mut self, loaded: Loaded) {
        let Some(index) = self.following() else {
            return;
        };
        let Loaded {
            input,
            mut meta,
            seekable,
            favorite,
            ..
        } = loaded;
        self.show_favorite(index, favorite, &mut meta);
        meta.source_rate(input.sample_rate());
        let input = input.with_gain(self.loudness.level(&meta.gain));
        let current = self.transfer.clone();
        let ended = move || !current.as_ref().is_some_and(Transfer::failed);
        if (self.player).follow(input, self.fade(index), ended).is_ok()
            && let Some(next) = &mut self.upcoming
        {
            next.track = Some((meta, seekable));
        }
    }

    fn show_favorite(&self, index: usize, told: Option<bool>, meta: &mut Metadata) {
        let track = &self.active[index];
        let changed = (self.listening.as_ref())
            .filter(|l| l.id == track.id)
            .and_then(|l| l.liked);
        if let Some(favorite) = changed.or(told) {
            self.catalog.like(&track.provider, &track.id, favorite);
        }
        if meta.favorite.is_some() {
            meta.favorite = Some(self.catalog.likes(track));
        }
    }

    fn change_output(&mut self, change: impl FnOnce(&mut Player)) {
        self.drop_next();
        self.update(|ui| ui.set_message(Default::default()));
        change(&mut self.player);
        if self.player.output_rate().is_none() || self.player.finished() {
            return;
        }
        let playing = self.player.playing();
        match self.queue.current() {
            Some(index) if self.streaming => {
                self.stream(index, Some(self.player.position()), !playing);
            }
            _ => {
                self.player.release();
                if playing && let Err(error) = self.player.toggle() {
                    self.update(move |ui| ui.set_message(error.into()));
                }
            }
        }
    }

    /// The sleep timer has done its work.
    fn wake_up(&mut self) {
        self.sleep = Sleep::Off;
        self.sleep_at = None;
        self.update(|ui| ui.set_sleep(0));
    }

    /// How long nothing can change on its own.
    fn rest(&self) -> Option<Duration> {
        let mut rest = self.sleep_at.map(|at| at - Instant::now());
        let mut within = |time: Duration| rest = Some(rest.map_or(time, |r| r.min(time)));
        if self.monitoring && self.visible {
            within(Duration::from_millis(if self.deck {
                100
            } else if self.spectrum {
                33
            } else if self.show_lyrics {
                100
            } else {
                200
            }));
        } else if self.monitoring {
            if self.reading.is_some() || self.listening.is_some() {
                within(Duration::from_secs(15));
            }
            if self.live() {
                within(Duration::from_secs(5));
            }
            if self.upcoming.is_none()
                && self.following().is_some()
                && let Some(left) = self.remaining()
            {
                within(Duration::from_secs_f64((left - LEAD).max(0.1)));
            }
        }
        if self.store.unsaved() && !self.monitoring {
            // Collect slider movements into one write, then sleep again.
            within(Duration::from_secs(2));
        }
        rest
    }

    fn tick(&mut self) {
        self.save_position(!self.monitoring);
        self.listen();
        self.show_program();
        self.show_state();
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
        self.follow_lyrics(pos);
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
                    // Rise at once, fall gradually so that short sounds stay visible.
                    let held = bars.row_data(i).unwrap_or(0.) - 0.05;
                    bars.set_row_data(i, level.max(held));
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
        let (reports, _) = mpsc::channel();
        Playback::new(
            Default::default(),
            Weak::new(),
            Cache::default(),
            Arc::default(),
            store,
            reports,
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

#[test]
fn the_queue_can_be_edited_while_a_library_list_stays() {
    let folder = tempfile::tempdir().unwrap();
    let (reports, _) = mpsc::channel();
    let mut p = Playback::new(
        Default::default(),
        Weak::new(),
        Cache::default(),
        Arc::default(),
        Arc::new(Store::open(folder.path().into())),
        reports,
    );
    let files: Vec<_> = ["a", "b", "c", "d"]
        .map(|name| file_entry(&folder.path().join(name).with_extension("flac")))
        .into();
    let titles = |p: &Playback| {
        let names: Vec<_> = p.active.iter().map(|t| t.title.clone()).collect();
        names.concat()
    };
    p.files = Arc::new(files.clone());
    p.browse("", p.files.clone());
    p.dispatch(Command::Select(1));
    p.dispatch(Command::Enqueue(3, true));
    assert_eq!((titles(&p).as_str(), p.current_row()), ("abdcd", 1));
    p.dispatch(Command::Move(1, 3));
    assert_eq!((titles(&p).as_str(), p.current_row()), ("adcbd", 3));
    p.dispatch(Command::Remove(0));
    assert_eq!((titles(&p).as_str(), p.current_row()), ("dcbd", 2));
    p.dispatch(Command::Remove(9));

    // Tags that arrive later reach the edited copy.
    let mut tagged = files[2].clone();
    tagged.title = "C".into();
    p.file_tags(2, vec![tagged]);
    assert_eq!(titles(&p), "dCbd");

    // The current track is gone, so its successor waits for the play button.
    p.dispatch(Command::Remove(2));
    assert_eq!((titles(&p).as_str(), p.current_row()), ("dCd", 2));
    p.dispatch(Command::Remove(2));
    assert_eq!((titles(&p).as_str(), p.queue.current()), ("dC", Some(1)));

    // A library list that is playing keeps its rows.
    p.location = library::Location::new(1, LibraryTab::Tracks, String::new());
    p.dispatch(Command::Enqueue(0, false));
    assert_eq!((titles(&p).as_str(), p.visible_list.len()), ("dCd", 2));
    p.dispatch(Command::Remove(0));
    assert_eq!(titles(&p), "dCd", "Rows of a library are not the queue");
    p.keep();
    assert_eq!(p.store.queue().unwrap().0.tracks.len(), 3);
    p.dispatch(Command::Empty);
    assert!(p.active.is_empty() && p.store.queue().is_none());
}

#[test]
fn similar_tracks_follow_the_last_one_only_once() {
    let folder = tempfile::tempdir().unwrap();
    let (reports, _) = mpsc::channel();
    let mut p = Playback::new(
        Default::default(),
        Weak::new(),
        Cache::default(),
        Arc::default(),
        Arc::new(Store::open(folder.path().into())),
        reports,
    );
    let track = |name: &str| file_entry(&folder.path().join(name).with_extension("flac"));
    p.active = Arc::new(vec![track("a"), track("b")]);
    p.queue.replace(2);
    p.queue.select(1);
    let last = track("b");
    p.dispatch(Command::Further(last.clone(), vec![track("c")]));
    assert_eq!(p.active.len(), 2, "nobody asked");
    p.continued = Some(last.clone());
    p.dispatch(Command::Further(last.clone(), vec![track("a"), track("c")]));
    assert_eq!(p.active.last(), Some(&track("c")));
    assert_eq!(p.active.len(), 3, "known tracks do not come back");
    p.dispatch(Command::Further(last, vec![track("d")]));
    assert_eq!(p.active.len(), 3);
    p.queue.select(2);
    p.continued = Some(track("c"));
    p.dispatch(Command::Further(track("c"), vec![track("a")]));
    assert_eq!(p.active.len(), 4, "a small library starts again");
}

#[test]
fn half_of_a_track_makes_one_play() {
    let now = Instant::now();
    let mut listening = Listening {
        session: None,
        id: "1".into(),
        tune: Tune::default(),
        started: 5,
        heard: Duration::from_secs(20),
        length: 60.,
        counted: false,
        playing: true,
        checked: now,
        told: now,
        liked: None,
    };
    assert_eq!(listening.check(true), []);
    listening.heard = Duration::from_secs(30);
    assert_eq!(listening.check(false), [Play::Heard(5), Play::Paused]);
    listening.heard = Duration::from_secs(60);
    assert_eq!(listening.check(true), [Play::Playing]);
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
    let (reports, updates) = mpsc::channel::<(Report, Session, String, f64, f64)>();
    let (flushed, done) = mpsc::channel();
    let warning = ui.as_weak();
    thread::spawn(move || {
        for (report, session, id, seconds, duration) in updates {
            let result = match report {
                Report::Position => session.progress(&id, seconds, duration),
                Report::Play(play) => {
                    // A play that does not arrive never interrupts the music.
                    let _ = session.report(&id, play, seconds, duration);
                    continue;
                }
                Report::Queue(ids, index) => {
                    let _ = session.save_queue(&ids, index, seconds);
                    continue;
                }
                Report::Favorite(favorite) => {
                    let _ = session.set_favorite(&id, favorite);
                    continue;
                }
            };
            if result.is_err() {
                let _ = warning.upgrade_in_event_loop(|ui| {
                    ui.set_message("Could not save your listening position.".into())
                });
            }
        }
        let _ = flushed.send(());
    });
    let worker = thread::spawn(move || {
        offline::show(&weak, &catalog.offline);
        if !store.settings().folders.is_empty() || catalog.offline.folder().is_some() {
            shelf::load(sender.clone(), store.clone(), catalog.local.clone());
        }
        let mut p = Playback::new(weak, sender, cache, catalog, store, reports);
        p.player.set_volume(volume);
        if p.store.settings().radio {
            p.dispatch(Command::Radio(true));
        }
        let wake = p.tx.clone();
        p.player.on_finished(move || {
            if let Some(tx) = wake.upgrade() {
                let _ = tx.send(Command::Finished);
            }
        });
        loop {
            let message = match p.rest() {
                Some(time) => rx.recv_timeout(time),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Command::Close) | Err(RecvTimeoutError::Disconnected) => {
                    p.save_position(true);
                    p.finish_listening(Some(p.player.position()));
                    p.keep();
                    if let Some(transfer) = p.transfer.take() {
                        transfer.cancel();
                    }
                    // Save progress on close with a bounded wait if the network is down.
                    drop(p.reports);
                    let _ = done.recv_timeout(Duration::from_millis(750));
                    if let Some(marks) = p.catalog.local.changed_marks() {
                        let _ = p.store.save_marks(&marks);
                    }
                    break;
                }
                Ok(command) => p.dispatch(command),
                Err(RecvTimeoutError::Timeout) if !p.monitoring => {
                    let _ = p.store.flush();
                }
                Err(RecvTimeoutError::Timeout) => (),
            }
            if p.player.changed() {
                p.arrive();
            }
            if p.sleep_at.is_some_and(|at| at <= Instant::now()) {
                p.wake_up();
                p.dispatch(Command::Play(false));
            }
            if p.monitoring && p.player.finished() {
                p.monitoring = false;
                if p.transfer.as_ref().is_some_and(Transfer::failed) {
                    p.update(|ui| {
                        ui.set_message("Audio stream interrupted. Play the track again.".into())
                    });
                } else if p.player.device_failed() {
                    let text = if p.speaking {
                        "The speaker did not take the sound. Check the network and the firewall."
                    } else {
                        "Output device unavailable."
                    };
                    p.update(|ui| ui.set_message(text.into()));
                } else {
                    p.advance(false, false);
                }
            }
            p.prepare_next();
            p.tick();
        }
    });
    let worker = std::cell::RefCell::new(Some(worker));
    ui.window().on_close_requested({
        let (tx, weak) = (tx.clone(), ui.as_weak());
        move || {
            if weak.upgrade().is_some_and(|ui| crate::tray::stays(&ui)) {
                return slint::CloseRequestResponse::HideWindow;
            }
            let _ = tx.send(Command::Close);
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
            slint::CloseRequestResponse::HideWindow
        }
    });
    tx
}
