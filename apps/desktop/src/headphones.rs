//! Headphone correction and crossfeed on the equalizer page.
use crate::{
    HeadphonePanel, HeadphoneRow, PlayerWindow, i18n::tr, playback::Command, state::Store,
};
use ferrodeck_audio::Correction;
use ferrodeck_cache::Cache;
use ferrodeck_providers::{Headphone, find_headphones, headphone_index};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    fs::File,
    io::Read,
    sync::{Arc, Mutex, mpsc::Sender},
    thread,
};

#[derive(Default)]
struct Search {
    index: Option<Arc<str>>,
    loading: bool,
    query: String,
    found: Vec<Headphone>,
    /// A late answer must not replace a newer choice.
    choice: usize,
}

type Shared = Arc<Mutex<Search>>;

fn show(ui: &PlayerWindow, search: &Shared) {
    let mut search = search.lock().unwrap();
    let Some(index) = search.index.clone() else {
        return;
    };
    search.found = find_headphones(&index, &search.query);
    let rows: Vec<_> = search
        .found
        .iter()
        .map(|h| HeadphoneRow {
            name: (&*h.name).into(),
            source: (&*h.source).into(),
        })
        .collect();
    let nothing = rows.is_empty() && !search.query.trim().is_empty();
    let panel = ui.global::<HeadphonePanel>();
    panel.set_status(if nothing { "No results" } else { "" }.into());
    panel.set_rows(ModelRc::new(VecModel::from(rows)));
}

fn load_index(ui: &PlayerWindow, search: &Shared, cache: &Cache) {
    {
        let mut search = search.lock().unwrap();
        if search.loading || search.index.is_some() {
            return;
        }
        search.loading = true;
    }
    ui.global::<HeadphonePanel>().set_status("Loading…".into());
    let (weak, search, cache) = (ui.as_weak(), search.clone(), cache.clone());
    thread::spawn(move || {
        let index = cache.thumbnail("autoeq", "index", 1, headphone_index);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let error = {
                let mut search = search.lock().unwrap();
                search.loading = false;
                match index {
                    Ok(text) => {
                        search.index = Some(String::from_utf8_lossy(&text).into());
                        None
                    }
                    Err(error) => Some(error),
                }
            };
            match error {
                Some(error) => ui.global::<HeadphonePanel>().set_status(error.into()),
                None => show(&ui, &search),
            }
        });
    });
}

pub fn bind(ui: &PlayerWindow, tx: Arc<Sender<Command>>, store: Arc<Store>, cache: Cache) {
    let panel = ui.global::<HeadphonePanel>();
    let search = Shared::default();
    let apply = {
        let (weak, store, search) = (ui.as_weak(), store.clone(), search.clone());
        move |change: Option<(String, String)>| {
            if let Some((name, text)) = change {
                search.lock().unwrap().choice += 1;
                store.edit(|s| {
                    s.headphones = name;
                    s.correction = text;
                });
            }
            let saved = store.settings();
            let correction = Correction::parse(&saved.correction);
            if let Some(ui) = weak.upgrade() {
                let panel = ui.global::<HeadphonePanel>();
                panel.set_name(match correction {
                    Some(_) => saved.headphones.into(),
                    None => Default::default(),
                });
                panel.set_crossfeed(saved.crossfeed);
                panel.set_status(Default::default());
            }
            let _ = tx.send(Command::Headphones(correction, saved.crossfeed));
        }
    };
    apply(None);
    panel.on_find({
        let (weak, search) = (ui.as_weak(), search.clone());
        move |query| {
            let Some(ui) = weak.upgrade() else { return };
            search.lock().unwrap().query = query.into();
            load_index(&ui, &search, &cache);
            show(&ui, &search);
        }
    });
    panel.on_choose({
        let (weak, search, apply) = (ui.as_weak(), search.clone(), apply.clone());
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let (headphone, choice) = {
                let mut search = search.lock().unwrap();
                search.choice += 1;
                let Some(found) = search.found.get(index as usize).cloned() else {
                    return;
                };
                (found, search.choice)
            };
            ui.global::<HeadphonePanel>().set_status("Loading…".into());
            let (weak, search, apply) = (weak.clone(), search.clone(), apply.clone());
            thread::spawn(move || {
                let text = headphone.correction();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if search.lock().unwrap().choice != choice {
                        return;
                    }
                    let name = format!("{} ({})", headphone.name, headphone.source);
                    match text {
                        Ok(text) if Correction::parse(&text).is_some() => apply(Some((name, text))),
                        Ok(_) => (ui.global::<HeadphonePanel>()).set_status(UNREADABLE.into()),
                        Err(error) => ui.global::<HeadphonePanel>().set_status(error.into()),
                    }
                });
            });
        }
    });
    panel.on_load_file({
        let (weak, apply) = (ui.as_weak(), apply.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some(path) = rfd::FileDialog::new()
                .set_title(tr(&ui, "Load file"))
                .add_filter("Equalizer APO", &["txt"])
                .pick_file()
            else {
                return;
            };
            let mut text = String::new();
            let read = File::open(&path).and_then(|f| f.take(64 * 1024).read_to_string(&mut text));
            if read.is_ok() && Correction::parse(&text).is_some() {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                apply(Some((name.into(), text)));
            } else {
                ui.global::<HeadphonePanel>().set_status(UNREADABLE.into());
            }
        }
    });
    panel.on_remove({
        let apply = apply.clone();
        move || apply(Some(Default::default()))
    });
    panel.on_set_crossfeed(move |on| {
        store.edit(|s| s.crossfeed = on);
        apply(None);
    });
}

const UNREADABLE: &str = "This file has no filters that FerroDeck understands.";
