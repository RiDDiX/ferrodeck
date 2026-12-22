//! Smart playlists: rules on this device, tracks from their source.
use crate::{
    MixRow, MixState, PlayerWindow,
    i18n::tr,
    playback::{Command, entry},
    state::Store,
};
use ferrodeck_providers::{Mix, MixOrder, Session, browser::MediaLibrary};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use std::{
    sync::{Arc, Mutex, mpsc::Sender},
    thread,
};

const ORDERS: [MixOrder; 4] = [
    MixOrder::Random,
    MixOrder::Newest,
    MixOrder::Frequent,
    MixOrder::Recent,
];
const COUNTS: [usize; 4] = [25, 50, 100, 200];

/// What the lists of the open editor stand for.
#[derive(Default)]
struct Form {
    mix: Mix,
    sources: Vec<(MediaLibrary, Session)>,
    /// IDs and names.
    genres: Vec<(String, String)>,
    /// Late answers for another source are dropped.
    request: usize,
}

type Shared = Arc<Mutex<Form>>;

fn row(mix: &Mix) -> MixRow {
    MixRow {
        name: (&*mix.name).into(),
        genre: (&*mix.genre_name).into(),
        from: mix.from as i32,
        to: mix.to as i32,
        favorites: mix.favorites,
        order: ORDERS.iter().position(|o| *o == mix.order).unwrap_or(0) as i32,
        count: mix.count as i32,
    }
}

fn show(ui: &PlayerWindow, store: &Store) {
    let rows: Vec<_> = store.settings().mixes.iter().map(row).collect();
    (ui.global::<MixState>()).set_rows(ModelRc::new(VecModel::from(rows)));
}

fn names(items: impl Iterator<Item = SharedString>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from_iter(items))
}

/// An empty field leaves the years open.
fn years(from: &str, to: &str) -> Option<(u32, u32)> {
    let year = |text: &str| match text.trim() {
        "" => Some(0),
        text => (text.parse().ok()).filter(|y| (1000..=2100).contains(y)),
    };
    let (from, to) = (year(from)?, year(to)?);
    (to == 0 || from <= to).then_some((from, to))
}

fn load_genres(ui: &PlayerWindow, form: &Shared) {
    let state = ui.global::<MixState>();
    let mut open = form.lock().unwrap();
    open.request += 1;
    open.genres.clear();
    let all = SharedString::from(tr(ui, "All genres"));
    state.set_genres(names([all.clone()].into_iter()));
    state.set_genre(0);
    let source = open.sources.get(state.get_source() as usize).cloned();
    state.set_loading(source.is_some());
    let Some((library, session)) = source else {
        return;
    };
    let (weak, form, request) = (ui.as_weak(), form.clone(), open.request);
    thread::spawn(move || {
        let found = session.genres(&library.id);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let mut open = form.lock().unwrap();
            if open.request != request {
                return;
            }
            let state = ui.global::<MixState>();
            state.set_loading(false);
            match found {
                Ok(found) => open.genres = found.into_iter().map(|g| (g.id, g.title)).collect(),
                Err(error) => state.set_error(error.into()),
            }
            let own = (library.provider == open.mix.scope).then_some(&open.mix.genre);
            let index = open.genres.iter().position(|(id, _)| Some(id) == own);
            let titles = open.genres.iter().map(|(_, name)| name.into());
            state.set_genres(names([all].into_iter().chain(titles)));
            state.set_genre(index.map_or(0, |i| i as i32 + 1));
        });
    });
}

pub fn libraries(
    tx: &Sender<Command>,
    then: impl FnOnce(Vec<(MediaLibrary, Session)>) + Send + 'static,
) {
    let _ = tx.send(Command::Libraries(Box::new(then)));
}

fn play(ui: &Weak<PlayerWindow>, tx: &Arc<Sender<Command>>, index: i32, mix: Mix) {
    let (weak, sender) = (ui.clone(), tx.clone());
    libraries(tx, move |sources| {
        thread::spawn(move || {
            let source =
                (sources.into_iter()).find(|(l, _)| l.provider == mix.scope && l.id == mix.library);
            let found = source
                .ok_or_else(|| "The source of this playlist is not connected.".to_owned())
                .and_then(|(_, session)| session.mix(&mix));
            let error = match found {
                Ok(found) if found.is_empty() => Some("No tracks match these rules.".to_owned()),
                Ok(found) => {
                    let tracks = found.iter().map(|t| entry(&mix.scope, t)).collect();
                    let _ = sender.send(Command::PlayAll(mix.name, tracks));
                    None
                }
                Err(error) => Some(error),
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let state = ui.global::<MixState>();
                if state.get_busy() == index {
                    state.set_busy(-1);
                }
                if let Some(error) = error {
                    ui.set_message(error.into());
                }
            });
        });
    });
}

pub fn bind(ui: &PlayerWindow, tx: Arc<Sender<Command>>, store: Arc<Store>) {
    show(ui, &store);
    let state = ui.global::<MixState>();
    let form = Shared::default();
    state.on_play({
        let (weak, tx, store) = (ui.as_weak(), tx.clone(), store.clone());
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let state = ui.global::<MixState>();
            let mix = store.settings().mixes.get(index as usize).cloned();
            if let Some(mix) = mix
                && state.get_busy() != index
            {
                state.set_busy(index);
                play(&weak, &tx, index, mix);
            }
        }
    });
    state.on_edit({
        let (weak, store, form) = (ui.as_weak(), store.clone(), form.clone());
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let mix = store.settings().mixes.get(index as usize).cloned();
            let mix = mix.unwrap_or(Mix {
                count: 50,
                ..Mix::default()
            });
            let state = ui.global::<MixState>();
            state.set_editing(index);
            state.set_form(row(&mix));
            state.set_error(Default::default());
            state.set_sources(Default::default());
            state.set_genres(Default::default());
            state.set_source(-1);
            state.set_loading(true);
            state.set_open(true);
            form.lock().unwrap().mix = mix;
            let (weak, form) = (weak.clone(), form.clone());
            libraries(&tx, move |mut sources| {
                sources.retain(|(library, session)| library.is_music && session.mixes());
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let state = ui.global::<MixState>();
                    let titles = sources.iter().map(|(library, _)| {
                        if library.provider.is_empty() {
                            tr(&ui, &library.name).into()
                        } else if library.name == library.service {
                            (&*library.name).into()
                        } else {
                            format!("{}  ·  {}", library.name, library.service).into()
                        }
                    });
                    state.set_sources(names(titles));
                    let mut open = form.lock().unwrap();
                    let own = (sources.iter()).position(|(l, _)| {
                        l.provider == open.mix.scope && l.id == open.mix.library
                    });
                    let first = (index < 0 && !sources.is_empty()).then_some(0);
                    state.set_source(own.or(first).map_or(-1, |i| i as i32));
                    if index >= 0 && own.is_none() {
                        state.set_error("The source of this playlist is not connected.".into());
                    }
                    open.sources = sources;
                    drop(open);
                    load_genres(&ui, &form);
                });
            });
        }
    });
    state.on_pick_source({
        let (weak, form) = (ui.as_weak(), form.clone());
        move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.global::<MixState>().set_error(Default::default());
                load_genres(&ui, &form);
            }
        }
    });
    state.on_save({
        let (weak, store, form) = (ui.as_weak(), store.clone(), form.clone());
        move |name, from, to, favorites, order, count| {
            let Some(ui) = weak.upgrade() else { return };
            let state = ui.global::<MixState>();
            let open = form.lock().unwrap();
            let Some((library, _)) = open.sources.get(state.get_source() as usize) else {
                state.set_error("The source of this playlist is not connected.".into());
                return;
            };
            if name.trim().is_empty() {
                state.set_error("Enter a name.".into());
                return;
            }
            let Some((from, to)) = years(&from, &to) else {
                state.set_error("Enter years with four digits, the first one first.".into());
                return;
            };
            if state.get_loading() {
                return;
            }
            let genre = (state.get_genre() as usize).checked_sub(1);
            let genre = genre.and_then(|i| open.genres.get(i).cloned());
            let (genre, genre_name) = genre.unwrap_or_default();
            let mix = Mix {
                name: name.trim().into(),
                scope: library.provider.clone(),
                library: library.id.clone(),
                genre,
                genre_name,
                from,
                to,
                favorites,
                order: ORDERS[order.clamp(0, 3) as usize],
                count: COUNTS[count.clamp(0, 3) as usize],
            };
            let index = state.get_editing() as usize;
            store.edit(|s| match s.mixes.get_mut(index) {
                Some(old) => *old = mix,
                None => s.mixes.push(mix),
            });
            state.set_open(false);
            show(&ui, &store);
        }
    });
    let weak = ui.as_weak();
    state.on_remove(move || {
        let Some(ui) = weak.upgrade() else { return };
        let state = ui.global::<MixState>();
        let index = state.get_editing() as usize;
        store.edit(|s| {
            if index < s.mixes.len() {
                s.mixes.remove(index);
            }
        });
        state.set_open(false);
        show(&ui, &store);
    });
}

#[test]
fn years_are_open_or_in_order() {
    assert_eq!(years("", " "), Some((0, 0)));
    assert_eq!(years("1990", ""), Some((1990, 0)));
    assert_eq!(years("", "1999"), Some((0, 1999)));
    assert_eq!(years("1990", "1990"), Some((1990, 1990)));
    for (from, to) in [("1999", "1990"), ("90", ""), ("x", ""), ("", "-1")] {
        assert_eq!(years(from, to), None);
    }
}
