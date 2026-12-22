use crate::{
    CollectionAction, CollectionState, PlayerWindow,
    i18n::tr,
    media,
    playback::{Catalog, Command},
};
use ferrodeck_cache::{Cache, PRESETS_MB};
use ferrodeck_playlists::{Format, Library, MAX_BYTES, Track};
use ferrodeck_providers::Session;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc::Sender},
    thread,
};

const MB: u64 = 1_000_000;

fn model(items: impl Iterator<Item = SharedString>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(items.collect::<Vec<_>>()))
}

fn caption(track: &Track) -> SharedString {
    let title = if !track.title.is_empty() {
        &track.title
    } else if !track.path.is_empty() {
        Path::new(&track.path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&track.path)
    } else {
        &track.id
    };
    [title, &track.artist, &track.album]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("  ·  ")
        .into()
}

fn display(ui: &PlayerWindow, library: &Library, index: i32) {
    let state = ui.global::<CollectionState>();
    let lists = library.lists();
    state.set_names(model(lists.iter().map(|list| list.name.as_str().into())));
    state.set_selected(index);
    let tracks = lists
        .get(index as usize)
        .map(|list| list.tracks.as_slice())
        .unwrap_or_default();
    state.set_sources(model(tracks.iter().map(|track| {
        if track.path.is_empty() {
            track.provider.split('-').next().unwrap_or_default().into()
        } else {
            "Local".into()
        }
    })));
    state.set_tracks(model(tracks.iter().map(caption)));
}

fn import(library: &mut Library, path: &Path) -> io::Result<usize> {
    let mut data = String::new();
    File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut data)?;
    let format = match path.extension().and_then(|s| s.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("json") => Format::Json,
        Some(ext) if ext.eq_ignore_ascii_case("m3u8") => Format::M3u8,
        _ => return Err(io::Error::other("Select an M3U8 or JSON file.")),
    };
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Import");
    // Resolve tracks at playback when all connected sources are available.
    library.import(
        format,
        &data,
        name,
        path.parent().unwrap_or(Path::new("")),
        &[],
    )
}

fn export(ui: &PlayerWindow, library: &Library, index: usize, json: bool) -> io::Result<bool> {
    let (format, ext) = if json {
        (Format::Json, "json")
    } else {
        (Format::M3u8, "m3u8")
    };
    let Some(path) = rfd::FileDialog::new()
        .set_title(tr(ui, "Export playlist"))
        .set_file_name(format!("Playlist.{ext}"))
        .add_filter(ext.to_uppercase(), &[ext])
        .save_file()
    else {
        return Ok(false);
    };
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case(ext))
    {
        return Err(io::Error::other(
            tr(ui, "Use a filename ending in .%1.").replace("%1", ext),
        ));
    }
    library.export_file(index, format, &path)?;
    Ok(true)
}

pub fn load_server(
    ui: slint::Weak<PlayerWindow>,
    tx: Arc<Sender<Command>>,
    session: Option<Session>,
    track: Track,
    request: i32,
) {
    thread::spawn(move || {
        let result = session
            .ok_or_else(|| "This action is unavailable.".to_string())
            .and_then(|s| s.server_playlists());
        let _ = ui.upgrade_in_event_loop(move |ui| {
            let state = ui.global::<CollectionState>();
            if !state.get_picking() || state.get_request() != request {
                return;
            }
            state.set_loading(false);
            let lists = match result {
                Ok(lists) => lists,
                Err(error) => {
                    state.set_save_error(error.into());
                    return;
                }
            };
            state.set_server_names(model(lists.iter().map(|list| list.name.as_str().into())));
            let weak = ui.as_weak();
            state.on_save_server(move |i, name| {
                let Some(ui) = weak.upgrade() else { return };
                let state = ui.global::<CollectionState>();
                if !state.get_picking()
                    || state.get_request() != request
                    || state.get_saving()
                    || !state.get_server_added().is_empty()
                    || !state.get_save_error().is_empty()
                {
                    return;
                }
                let target = if i < 0 {
                    None
                } else {
                    let Some(list) = lists.get(i as usize) else {
                        return;
                    };
                    Some(list.clone())
                };
                state.set_saving(true);
                let _ = tx.send(Command::ServerSave(
                    track.provider.clone(),
                    track.id.clone(),
                    target,
                    name.into(),
                ));
            });
        });
    });
}

fn bind_picker(
    ui: &PlayerWindow,
    library: Arc<Mutex<Library>>,
    catalog: Arc<Catalog>,
    tx: Arc<Sender<Command>>,
) {
    let state = ui.global::<CollectionState>();
    let picked = Arc::new(Mutex::new(Track::default()));
    state.on_refresh_saved({
        let weak = ui.as_weak();
        let library = library.clone();
        let catalog = catalog.clone();
        move |playing_only| {
            let Some(ui) = weak.upgrade() else { return };
            let Ok(library) = library.try_lock() else {
                return;
            };
            let state = ui.global::<CollectionState>();
            let playing = catalog.playing.lock().unwrap();
            state.set_playing_saved(
                playing
                    .as_ref()
                    .is_some_and(|track| library.lists().iter().any(|list| list.includes(track))),
            );
            if !playing_only {
                let saved = library.membership(&catalog.rows.lock().unwrap());
                state.set_saved(ModelRc::new(VecModel::from(saved)));
            }
        }
    });
    state.on_pick({
        let weak = ui.as_weak();
        let library = library.clone();
        let picked = picked.clone();
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let state = ui.global::<CollectionState>();
            if state.get_picking() {
                return;
            }
            let Some(track) = catalog.track(index) else {
                ui.set_message("Track unavailable.".into());
                return;
            };
            // Playlists never hold addresses.
            if track.provider.starts_with("Radio-") {
                ui.set_message("Stations have their own list. Mark them with the heart.".into());
                return;
            }
            let included: Vec<_> = library
                .lock()
                .unwrap()
                .lists()
                .iter()
                .map(|list| list.includes(&track))
                .collect();
            state.set_included(ModelRc::new(VecModel::from(included)));
            state.set_song(caption(&track));
            state.set_added(-1);
            state.set_service(
                ferrodeck_providers::playlist_service(&track.provider, &track.id).into(),
            );
            state.set_server_added(Default::default());
            state.set_loading(false);
            state.set_request(state.get_request().wrapping_add(1));
            state.set_save_error(Default::default());
            *picked.lock().unwrap() = track;
            state.set_picking(true);
        }
    });
    state.on_dismiss_picker({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let state = ui.global::<CollectionState>();
            if !state.get_saving() {
                state.set_picking(false);
                state.set_server_names(Default::default());
                state.on_save_server(|_, _| {});
            }
        }
    });
    state.on_load_server({
        let weak = ui.as_weak();
        let picked = picked.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let state = ui.global::<CollectionState>();
            if !state.get_picking() || state.get_saving() || state.get_loading() {
                return;
            }
            state.set_loading(true);
            let _ = tx.send(Command::ServerLists(
                picked.lock().unwrap().clone(),
                state.get_request(),
            ));
        }
    });
    let weak = ui.as_weak();
    state.on_save(move |index, name| {
        let Some(ui) = weak.upgrade() else { return };
        let state = ui.global::<CollectionState>();
        if !state.get_picking() || state.get_saving() {
            return;
        }
        state.set_saving(true);
        state.set_save_error(Default::default());
        let added = state.get_added();
        let created = state.get_created();
        let weak = weak.clone();
        let picked = picked.clone();
        let library = library.clone();
        thread::spawn(move || {
            let result = {
                let mut track = picked.lock().unwrap();
                if added < 0 {
                    *track = media::tagged(std::mem::take(&mut *track));
                }
                let mut lists = library.lock().unwrap();
                if added >= 0 {
                    lists.undo_add(added as usize, &track, created).map(|_| -1)
                } else if index < 0 {
                    lists
                        .create_with_track(&name, track.clone())
                        .map(|i| i as i32)
                } else {
                    lists.add(index as usize, track.clone()).map(|_| index)
                }
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let state = ui.global::<CollectionState>();
                state.set_saving(false);
                match result {
                    Ok(i) => {
                        display(&ui, &library.lock().unwrap(), state.get_selected());
                        state.set_created(index < 0);
                        state.set_added(i);
                        if i < 0 {
                            state.set_picking(false);
                        }
                    }
                    Err(error) => state.set_save_error(error.to_string().into()),
                }
                state.invoke_refresh_saved(false);
            });
        });
    });
}

pub fn bind(
    ui: &PlayerWindow,
    path: PathBuf,
    cache: Cache,
    catalog: Arc<Catalog>,
    tx: Arc<Sender<Command>>,
) {
    bind_cache(ui, cache);
    let state = ui.global::<CollectionState>();
    let library = match Library::open(path) {
        Ok(library) => library,
        Err(error) => {
            state.set_error(error.to_string().into());
            let weak = ui.as_weak();
            state.on_pick(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.set_message("Playlists unavailable.".into());
                }
            });
            return;
        }
    };
    display(ui, &library, -1);
    let library = Arc::new(Mutex::new(library));
    bind_picker(ui, library.clone(), catalog.clone(), tx.clone());
    let weak = ui.as_weak();
    state.on_edit(move |action, i, to, name| {
        use CollectionAction::*;
        let Some(ui) = weak.upgrade() else {
            return false;
        };
        let Ok(mut library) = library.try_lock() else {
            return false;
        };
        let selected = ui.global::<CollectionState>().get_selected();
        let index = selected as usize;
        let pos = i as usize;
        let mut apply = || -> io::Result<bool> {
            let mut next = selected;
            match action {
                Select => next = i,
                CreateList => next = library.create(&name)? as i32,
                Rename => library.rename(index, &name)?,
                DeleteList => {
                    library.delete(index)?;
                    next = -1;
                }
                Add => {
                    let track = catalog
                        .track(i)
                        .ok_or_else(|| io::Error::other("Track unavailable."))?;
                    library.add(index, media::tagged(track))?;
                }
                Remove => library.remove(index, pos)?,
                Reorder if selected < 0 => library.move_list(pos, to as usize)?,
                Reorder => library.move_track(index, pos, to as usize)?,
                Play => {
                    if let Some(list) = library.lists().get(index)
                        && pos < list.tracks.len()
                    {
                        let _ = tx.send(Command::Playlist(
                            list.name.clone(),
                            list.tracks.clone(),
                            pos,
                        ));
                    }
                    return Ok(true);
                }
                ImportFile => {
                    let Some(path) = rfd::FileDialog::new()
                        .set_title(tr(&ui, "Import playlist"))
                        .add_filter(tr(&ui, "M3U8 and JSON"), &["m3u8", "json"])
                        .pick_file()
                    else {
                        return Ok(false);
                    };
                    next = import(&mut library, &path)? as i32;
                }
                ExportFile => return export(&ui, &library, index, i == 1),
            }
            display(&ui, &library, next);
            Ok(true)
        };
        let result = apply();
        drop(library);
        if matches!(action, Add | Remove | DeleteList | ImportFile) {
            ui.global::<CollectionState>().invoke_refresh_saved(false);
        }
        result.unwrap_or_else(|error| {
            ui.set_message(
                format!("{} · {}", tr(&ui, "Playlist"), tr(&ui, &error.to_string())).into(),
            );
            false
        })
    });
}

fn limit(preset: i32, custom: &str) -> io::Result<u64> {
    let mb = if preset as usize == PRESETS_MB.len() {
        custom.trim().parse::<u64>().ok().filter(|&n| n > 0)
    } else {
        PRESETS_MB.get(preset as usize).copied()
    };
    mb.and_then(|n| n.checked_mul(MB))
        .ok_or_else(|| io::Error::other("Enter a whole number of MB."))
}

pub fn limits(ui: &PlayerWindow) {
    let state = ui.global::<CollectionState>();
    let presets = PRESETS_MB.into_iter().map(|mb| match mb {
        0 => tr(ui, "Disabled").into(),
        1..1000 => format!("{mb} {}", tr(ui, "MB")).into(),
        _ => format!("{} {}", mb / 1000, tr(ui, "GB")).into(),
    });
    state.set_limits(model(presets.chain([tr(ui, "Custom (MB)").into()])));
}

fn bind_cache(ui: &PlayerWindow, cache: Cache) {
    let state = ui.global::<CollectionState>();
    let weak = ui.as_weak();
    let refresh = {
        let cache = cache.clone();
        let weak = weak.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let state = ui.global::<CollectionState>();
            let usage = cache.usage();
            let occupied = usage.audio + usage.covers;
            let separator = ui.global::<crate::I18n>().get_decimal_separator();
            let mb =
                |bytes| format!("{:.2}", bytes as f64 / MB as f64).replace('.', separator.as_str());
            state.set_used(occupied as f32 / usage.limit.max(1) as f32);
            state.set_usage(
                tr(&ui, "%1 of %2 MB used")
                    .replace("%1", &mb(occupied))
                    .replace("%2", &(usage.limit / MB).to_string())
                    .into(),
            );
            state.set_details(
                tr(&ui, "Audio %1 MB  ·  Covers %2 MB")
                    .replace("%1", &mb(usage.audio))
                    .replace("%2", &mb(usage.covers))
                    .into(),
            );
        }
    };
    let settings = {
        let cache = cache.clone();
        let refresh = refresh.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let state = ui.global::<CollectionState>();
            let usage = cache.usage();
            let index = PRESETS_MB.iter().position(|&n| n * MB == usage.limit);
            state.set_preset(index.unwrap_or(PRESETS_MB.len()) as i32);
            state.set_custom(if index.is_none() {
                (usage.limit / MB).to_string().into()
            } else {
                "".into()
            });
            state.set_automatic(usage.automatic);
            refresh();
        }
    };
    settings();
    state.on_refresh(refresh);
    let weak = ui.as_weak();
    state.on_clear({
        let weak = weak.clone();
        let cache = cache.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                if let Err(error) = cache.clear() {
                    ui.set_message(
                        format!("{} · {}", tr(&ui, "Cache"), tr(&ui, &error.to_string())).into(),
                    );
                }
                ui.global::<CollectionState>().invoke_refresh();
            }
        }
    });
    state.on_configure(move |preset, custom, automatic| {
        if let Some(ui) = weak.upgrade() {
            if let Err(error) = limit(preset, &custom).and_then(|n| cache.configure(n, automatic)) {
                ui.set_message(
                    format!("{} · {}", tr(&ui, "Cache"), tr(&ui, &error.to_string())).into(),
                );
            }
            settings();
        }
    });
}

#[test]
fn cache_budget_in_decimal_megabytes() {
    assert_eq!(limit(0, "").unwrap(), 0);
    assert_eq!(limit(3, "").unwrap(), 1_000_000_000);
    assert_eq!(limit(7, "126").unwrap(), 126_000_000);
    for value in ["0", "-1", "3,5", "18446744073709551615"] {
        assert!(limit(7, value).is_err());
    }
}
