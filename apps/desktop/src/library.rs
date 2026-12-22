use crate::{
    LibraryPanel, LibraryRow, LibraryTab, PlayerWindow, media,
    playback::{Catalog, Command},
};
use ferrodeck_cache::Cache;
use ferrodeck_playlists::Track as Entry;
use ferrodeck_providers::{
    Session,
    browser::{Browser, LibraryItem, LibraryView, MediaLibrary},
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    thread,
};

#[derive(Clone)]
pub struct Location {
    pub tab: LibraryTab,
    index: i32,
    query: String,
    parents: Vec<(i32, String, String)>,
    /// The list that each step left.
    trail: Vec<LibraryTab>,
    /// How to sort all albums.
    pub order: i32,
    /// The list that the first step started from.
    root: LibraryTab,
}

impl Location {
    pub fn new(index: i32, tab: LibraryTab, query: String) -> Self {
        Self {
            tab,
            index,
            query,
            parents: Vec::new(),
            trail: Vec::new(),
            order: 0,
            root: tab,
        }
    }

    pub fn view(&self) -> LibraryView {
        match self.tab {
            LibraryTab::Artists if !self.parents.is_empty() => LibraryView::Relatives,
            LibraryTab::Artists => LibraryView::Artists,
            LibraryTab::Genres => LibraryView::Genres,
            LibraryTab::Favorites => LibraryView::Favorites,
            LibraryTab::Playlists => LibraryView::Playlists,
            LibraryTab::Tracks if self.root == LibraryTab::Playlists => LibraryView::Playlist,
            LibraryTab::Albums if !self.parents.is_empty() => {
                if self.root == LibraryTab::Genres {
                    LibraryView::Genre
                } else {
                    LibraryView::Albums
                }
            }
            LibraryTab::Albums if self.query.is_empty() => match self.order {
                1 => LibraryView::Newest,
                2 => LibraryView::Recent,
                3 => LibraryView::Frequent,
                4 => LibraryView::Random,
                _ => LibraryView::Albums,
            },
            LibraryTab::Albums => LibraryView::Albums,
            LibraryTab::Tracks | LibraryTab::None => LibraryView::Tracks,
        }
    }

    pub fn index(&self) -> i32 {
        self.parents.last().map_or(self.index, |p| p.0)
    }

    pub fn library(&self, browser: &Browser) -> Option<MediaLibrary> {
        let index = usize::try_from(self.index() - 1).ok()?;
        browser.libraries().into_iter().nth(index)
    }

    pub fn query(&self) -> &str {
        if self.parents.is_empty() {
            &self.query
        } else {
            ""
        }
    }

    pub fn parent(&self) -> (&str, &str) {
        self.parents
            .last()
            .map_or(("", ""), |(_, id, title)| (id, title))
    }

    pub fn navigate(&mut self, item: Option<(i32, String, String)>) -> bool {
        use LibraryTab::*;
        if let Some(item) = item {
            let next = match self.tab {
                Artists | Genres => Albums,
                Albums | Playlists => Tracks,
                _ => return false,
            };
            self.step(next, item);
            true
        } else if let Some(tab) = self.trail.pop() {
            self.tab = tab;
            self.parents.pop();
            true
        } else {
            false
        }
    }

    fn step(&mut self, next: LibraryTab, item: (i32, String, String)) {
        self.trail.push(self.tab);
        self.parents.push(item);
        self.tab = next;
    }

    /// The artist whose albums are shown.
    pub fn artist(&self) -> Option<&(i32, String, String)> {
        let shown = self.tab == LibraryTab::Albums && self.root == LibraryTab::Artists;
        self.parents.last().filter(|_| shown)
    }

    /// From an artist to others like it.
    pub fn relate(&mut self) -> bool {
        let Some(artist) = self.artist().cloned() else {
            return false;
        };
        self.step(LibraryTab::Artists, artist);
        true
    }
}

pub fn bind(ui: &PlayerWindow, tx: Arc<Sender<Command>>) {
    let panel = ui.global::<LibraryPanel>();
    let sender = tx.clone();
    panel.on_search(move |index, query, tab| {
        let _ = sender.send(Command::Search(index, query.into(), tab));
    });
    let sender = tx.clone();
    panel.on_refresh_libraries(move |query, tab| {
        let _ = sender.send(Command::Refresh(query.into(), tab));
    });
    let sender = tx.clone();
    panel.on_more(move || {
        let _ = sender.send(Command::More);
    });
    let sender = tx.clone();
    panel.on_switch_tab(move |tab| {
        let _ = sender.send(Command::Tab(tab));
    });
    let sender = tx.clone();
    panel.on_set_order(move |order| {
        let _ = sender.send(Command::Order(order));
    });
    let sender = tx.clone();
    panel.on_enter(move |index, id, title| {
        let _ = sender.send(Command::Navigate(Some((index, id.into(), title.into()))));
    });
    let sender = tx.clone();
    panel.on_back(move || {
        let _ = sender.send(Command::Navigate(None));
    });
    let sender = tx.clone();
    panel.on_relatives(move || {
        let _ = sender.send(Command::Relatives);
    });
    let sender = tx.clone();
    panel.on_play_artist(move |radio| {
        let _ = sender.send(Command::PlayArtist(radio));
    });
    panel.on_take_over(move || {
        let _ = tx.send(Command::TakeOver);
    });
}

/// Actions on the tracks and albums in the lists.
pub fn bind_menu(ui: &PlayerWindow, catalog: Arc<Catalog>, tx: Arc<Sender<Command>>) {
    let panel = ui.global::<LibraryPanel>();
    macro_rules! bind {
        ($callback:ident, |$($arg:ident),*| $command:expr) => {
            let sender = tx.clone();
            panel.$callback(move |$($arg),*| { let _ = sender.send($command); });
        };
    }
    bind!(on_enqueue, |row, next| Command::Enqueue(row, next));
    bind!(on_enqueue_group, |index, id, tab, next| {
        Command::EnqueueGroup(index, id.into(), tab, next)
    });
    bind!(on_remove, |row| Command::Remove(row));
    bind!(on_reorder, |from, to| Command::Move(from, to));
    let sender = tx.clone();
    panel.on_empty(move || {
        let _ = sender.send(Command::Empty);
    });
    bind!(on_download, |row| Command::Download(row));
    bind!(on_download_group, |index, id, tab| Command::DownloadGroup(
        index,
        id.into(),
        tab
    ));
    bind!(on_remove_download, |row| Command::RemoveDownload(row));
    bind!(on_remove_download_group, |index, id, tab| {
        Command::RemoveDownloadGroup(index, id.into(), tab)
    });
    let sender = tx.clone();
    panel.on_download_list(move || {
        let _ = sender.send(Command::DownloadList);
    });
    bind!(on_favorite, |row| Command::Favorite(row));
    bind!(on_play_similar, |row| Command::Similar(row));
    let weak = ui.as_weak();
    panel.on_inspect(move |row| {
        let Some(ui) = weak.upgrade() else { return };
        let panel = ui.global::<LibraryPanel>();
        let track = catalog.track(row).unwrap_or_default();
        let service = ferrodeck_providers::playlist_service(&track.provider, &track.id);
        let own = track.provider.is_empty() && catalog.local.favorite(&track.path).is_some();
        let station = track.provider.starts_with("Radio-");
        panel.set_likable(own || !service.is_empty() || station);
        panel.set_relatable(own || !service.is_empty());
        let path = std::path::Path::new(&track.path);
        let whole = ferrodeck_audio::cue::holder(path) == path;
        panel.set_own(track.provider.is_empty() && !track.path.is_empty() && whole);
        panel.set_liked(catalog.likes(&track));
        let copied = catalog.offline.has(&track);
        panel.set_downloaded(copied);
        panel.set_downloadable(!copied && downloadable(&track));
    });
}

/// Books need their server, which keeps the position and the chapters.
fn downloadable(track: &Entry) -> bool {
    let own = ["Audiobookshelf-", "Radio-"];
    !track.provider.is_empty() && !own.iter().any(|p| track.provider.starts_with(p))
}

pub fn reset(ui: &PlayerWindow) {
    let panel = ui.global::<LibraryPanel>();
    panel.set_tab(LibraryTab::None);
    panel.set_parent_title(Default::default());
    panel.set_rows(Default::default());
    panel.on_thumbnail(|_, _, _| {});
    panel.on_scrolled(|| {});
}

pub fn append(ui: &PlayerWindow, items: Vec<LibraryItem>) {
    let panel = ui.global::<LibraryPanel>();
    let rows = panel.get_rows();
    let entries = items.into_iter().map(|item| LibraryRow {
        library_index: item.library_index as i32 + 1,
        id: item.id.into(),
        title: item.title.into(),
        subtitle: item.subtitle.into(),
        cover_id: item.cover_id.unwrap_or_default().into(),
        ..Default::default()
    });
    if let Some(model) = rows.as_any().downcast_ref::<VecModel<LibraryRow>>() {
        model.extend(entries);
    } else {
        panel.set_rows(ModelRc::new(VecModel::from(entries.collect::<Vec<_>>())));
    }
}

const THUMB_SIZE: u32 = 88;
const THUMB_LIMIT: usize = 6 * 1024 * 1024 / (THUMB_SIZE * THUMB_SIZE * 4) as usize;

fn set_cover(rows: &ModelRc<LibraryRow>, index: usize, cover: slint::Image) {
    if let Some(mut item) = rows.row_data(index) {
        item.cover = cover;
        rows.set_row_data(index, item);
    }
}

// Scrolling drops queued work. Replacing the callback cancels the previous view.
pub fn thumbnails(ui: &PlayerWindow, sessions: Vec<(String, Session)>, cache: Cache) {
    let (tx, rx) = mpsc::sync_channel(1);
    let tx = Arc::new(tx);
    let active = Arc::downgrade(&tx);
    let pending = Arc::new(Mutex::new(VecDeque::<(usize, usize, String)>::new()));
    let panel = ui.global::<LibraryPanel>();
    let requests = pending.clone();
    panel.on_scrolled(move || requests.lock().unwrap().clear());
    let requests = pending.clone();
    panel.on_thumbnail(move |index, library, id| {
        let mut requests = requests.lock().unwrap();
        let index = index as usize;
        if !requests.iter().any(|r| r.0 == index) {
            if requests.len() == THUMB_LIMIT {
                requests.pop_front();
            }
            requests.push_back((index, (library - 1) as usize, id.into()));
            let _ = tx.try_send(());
        }
    });
    let weak = ui.as_weak();
    thread::spawn(move || {
        let mut resident = VecDeque::new();
        let mut failed = HashSet::new();
        for () in rx {
            while active.strong_count() > 0 {
                let Some((index, library, id)) = pending.lock().unwrap().pop_front() else {
                    break;
                };
                if resident.contains(&index) || failed.contains(&index) {
                    continue;
                }
                let Some((scope, session)) = sessions.get(library) else {
                    continue;
                };
                let Ok(bytes) = cache.thumbnail(scope, &id, THUMB_SIZE, || {
                    session.thumbnail(&id, THUMB_SIZE)
                }) else {
                    failed.insert(index);
                    continue;
                };
                if active.strong_count() == 0 {
                    break;
                }
                let Some(thumb) = media::decode_art(&bytes, THUMB_SIZE) else {
                    failed.insert(index);
                    continue;
                };
                let evicted = retain_thumbnail(&mut resident, index);
                let live = active.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if live.strong_count() == 0 {
                        return;
                    }
                    let rows = ui.global::<LibraryPanel>().get_rows();
                    if let Some(old) = evicted {
                        // An empty cover requests a reload when this row reappears.
                        set_cover(&rows, old, slint::Image::default());
                    }
                    set_cover(&rows, index, media::artwork(thumb));
                });
            }
        }
    });
}

fn retain_thumbnail(resident: &mut VecDeque<usize>, index: usize) -> Option<usize> {
    resident.push_back(index);
    if resident.len() > THUMB_LIMIT {
        resident.pop_front()
    } else {
        None
    }
}

#[test]
fn thumbnails_evict_and_allow_reloading_earlier_rows() {
    let mut resident = VecDeque::new();
    for index in 0..THUMB_LIMIT {
        assert_eq!(retain_thumbnail(&mut resident, index), None);
    }
    assert_eq!(retain_thumbnail(&mut resident, THUMB_LIMIT), Some(0));
    assert!(!resident.contains(&0));
    assert_eq!(retain_thumbnail(&mut resident, 0), Some(1));
    assert!(resident.contains(&0));
    assert!(resident.len() * THUMB_SIZE.pow(2) as usize * 4 <= 6 * 1024 * 1024);
}

#[test]
fn back_follows_the_original_album_path() {
    let mut location = Location::new(0, LibraryTab::Artists, "Sing".into());
    assert_eq!(location.index(), 0);
    assert!(location.navigate(Some((2, "1".into(), "Singer".into()))));
    assert_eq!(location.tab, LibraryTab::Albums);
    assert_eq!(location.index(), 2);
    assert_eq!(location.query(), "");
    assert!(location.navigate(Some((2, "2".into(), "Record".into()))));
    assert_eq!(location.tab, LibraryTab::Tracks);
    assert_eq!(location.parent(), ("2", "Record"));
    assert!(location.navigate(None));
    assert_eq!(location.parent(), ("1", "Singer"));
    assert_eq!(location.index(), 2);
    assert_eq!(location.query(), "");
    assert!(location.navigate(None));
    assert_eq!(location.tab, LibraryTab::Artists);
    assert_eq!(location.index(), 0);
    assert_eq!(location.query(), "Sing");
    assert!(!location.navigate(None));
    assert!(!location.relate(), "a list of artists is no artist");
    location.navigate(Some((2, "1".into(), "Singer".into())));
    assert!(location.relate());
    assert_eq!(location.view(), LibraryView::Relatives);
    assert_eq!(location.parent(), ("1", "Singer"));
    location.navigate(Some((2, "3".into(), "Other".into())));
    assert_eq!(location.view(), LibraryView::Albums);
    assert_eq!(location.artist().unwrap().2, "Other");
    location.navigate(None);
    assert_eq!(location.view(), LibraryView::Relatives);
    location.navigate(None);
    assert_eq!(location.artist().unwrap().2, "Singer");
    location.navigate(None);
    assert_eq!(location.query(), "Sing");
    let mut lists = Location::new(1, LibraryTab::Playlists, String::new());
    assert!(lists.navigate(Some((1, "7".into(), "Mix".into()))));
    assert_eq!(lists.view(), LibraryView::Playlist);
    assert!(lists.navigate(None));
    assert_eq!(lists.view(), LibraryView::Playlists);
    assert!(!lists.navigate(None));
    let mut direct = Location::new(2, LibraryTab::Albums, "Rec".into());
    assert!(direct.navigate(Some((2, "2".into(), "Record".into()))));
    assert!(direct.navigate(None));
    assert_eq!(direct.tab, LibraryTab::Albums);
    assert_eq!(direct.index(), 2);
    assert_eq!(direct.query(), "Rec");
    assert!(!direct.navigate(None));
}
