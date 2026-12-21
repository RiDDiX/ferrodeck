use crate::{LibraryPanel, LibraryRow, LibraryTab, PlayerWindow, media, playback::Command};
use ferrodeck_cache::Cache;
use ferrodeck_providers::{Session, browser::LibraryItem};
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
}

impl Location {
    pub fn new(index: i32, tab: LibraryTab, query: String) -> Self {
        Self {
            tab,
            index,
            query,
            parents: Vec::new(),
        }
    }

    pub fn index(&self) -> i32 {
        self.parents.last().map_or(self.index, |p| p.0)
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
        self.tab = match (self.tab, item.is_some()) {
            (Artists, true) => Albums,
            (Albums, true) => Tracks,
            (Tracks, false) if !self.parents.is_empty() => Albums,
            (Albums, false) if !self.parents.is_empty() => Artists,
            _ => return false,
        };
        if let Some(item) = item {
            self.parents.push(item);
        } else {
            self.parents.pop();
        }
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
    panel.on_enter(move |index, id, title| {
        let _ = sender.send(Command::Navigate(Some((index, id.into(), title.into()))));
    });
    panel.on_back(move || {
        let _ = tx.send(Command::Navigate(None));
    });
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
    let mut direct = Location::new(2, LibraryTab::Albums, "Rec".into());
    assert!(direct.navigate(Some((2, "2".into(), "Record".into()))));
    assert!(direct.navigate(None));
    assert_eq!(direct.tab, LibraryTab::Albums);
    assert_eq!(direct.index(), 2);
    assert_eq!(direct.query(), "Rec");
    assert!(!direct.navigate(None));
}
