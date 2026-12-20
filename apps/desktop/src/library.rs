use crate::{LibraryPanel, LibraryRow, LibraryTab, PlayerWindow, media, playback::Command};
use ferrodeck_cache::Cache;
use ferrodeck_providers::{Session, browser::LibraryItem};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    collections::HashSet,
    sync::{
        Arc,
        mpsc::{self, Sender},
    },
    thread,
};

#[derive(Clone, Default)]
pub struct Location {
    pub tab: LibraryTab,
    parents: Vec<(String, String)>,
}

impl Location {
    pub fn new(tab: LibraryTab) -> Self {
        Self {
            tab,
            parents: Vec::new(),
        }
    }

    pub fn parent(&self) -> (&str, &str) {
        self.parents
            .last()
            .map_or(("", ""), |(id, title)| (id, title))
    }

    pub fn navigate(&mut self, item: Option<(String, String)>) -> bool {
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
    panel.on_switch_tab(move |tab| {
        let _ = sender.send(Command::Tab(tab));
    });
    let sender = tx.clone();
    panel.on_enter(move |id, title| {
        let _ = sender.send(Command::Navigate(Some((id.into(), title.into()))));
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
    panel.on_thumbnail(|_, _| {});
}

pub fn append(ui: &PlayerWindow, items: Vec<LibraryItem>) {
    let panel = ui.global::<LibraryPanel>();
    let rows = panel.get_rows();
    let entries = items.into_iter().map(|item| LibraryRow {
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

// Only visible rows ask for artwork. Replacing the callback cancels the previous view.
pub fn thumbnails(ui: &PlayerWindow, session: Session, cache: Cache) {
    let (tx, rx) = mpsc::channel::<(usize, String)>();
    let tx = Arc::new(tx);
    let active = Arc::downgrade(&tx);
    ui.global::<LibraryPanel>().on_thumbnail(move |index, id| {
        let _ = tx.send((index as usize, id.into()));
    });
    let weak = ui.as_weak();
    thread::spawn(move || {
        let scope = session.cache_scope();
        let mut requested = HashSet::new();
        for (index, id) in rx {
            if active.strong_count() == 0 {
                break;
            }
            if !requested.insert(index) {
                continue;
            }
            let Ok(bytes) = cache.cover(&scope, &id, || session.cover(&id)) else {
                continue;
            };
            let Some(thumb) = media::decode_art(&bytes, 88) else {
                continue;
            };
            let live = active.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let rows = ui.global::<LibraryPanel>().get_rows();
                if live.strong_count() > 0
                    && let Some(mut item) = rows.row_data(index)
                {
                    item.cover = media::artwork(thumb);
                    rows.set_row_data(index, item);
                }
            });
        }
    });
}

#[test]
fn back_follows_the_original_album_path() {
    let mut location = Location::new(LibraryTab::Artists);
    assert!(location.navigate(Some(("1".into(), "Singer".into()))));
    assert_eq!(location.tab, LibraryTab::Albums);
    assert!(location.navigate(Some(("2".into(), "Record".into()))));
    assert_eq!(location.tab, LibraryTab::Tracks);
    assert_eq!(location.parent(), ("2", "Record"));
    assert!(location.navigate(None));
    assert_eq!(location.parent(), ("1", "Singer"));
    assert!(location.navigate(None));
    assert_eq!(location.tab, LibraryTab::Artists);
    assert!(!location.navigate(None));
    let mut direct = Location::new(LibraryTab::Albums);
    assert!(direct.navigate(Some(("2".into(), "Record".into()))));
    assert!(direct.navigate(None));
    assert_eq!(direct.tab, LibraryTab::Albums);
    assert!(!direct.navigate(None));
}
