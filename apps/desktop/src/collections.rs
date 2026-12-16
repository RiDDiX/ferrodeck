use crate::{CollectionAction, CollectionState, PlayerWindow, i18n::tr};
use ferrodeck_cache::{Cache, PRESETS_MB};
use ferrodeck_playlists::{Format, Library, MAX_BYTES, Track};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{
    cell::RefCell,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

const MB: u64 = 1_000_000;

fn model(items: impl Iterator<Item = SharedString>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(items.collect::<Vec<_>>()))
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
    state.set_tracks(model(tracks.iter().map(|track| {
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
    })));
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

pub fn bind(
    ui: &PlayerWindow,
    path: PathBuf,
    cache: Cache,
    catalog: impl Fn() -> Vec<Track> + 'static,
    play: impl Fn(&str, &[Track], usize) + 'static,
) {
    bind_cache(ui, cache);
    let state = ui.global::<CollectionState>();
    let library = match Library::open(path) {
        Ok(library) => library,
        Err(error) => {
            state.set_error(error.to_string().into());
            return;
        }
    };
    display(ui, &library, -1);
    let library = RefCell::new(library);
    let weak = ui.as_weak();
    state.on_edit(move |action, i, to, name| {
        use CollectionAction::*;
        let Some(ui) = weak.upgrade() else {
            return false;
        };
        let Ok(mut library) = library.try_borrow_mut() else {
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
                    let track = catalog()
                        .into_iter()
                        .nth(pos)
                        .ok_or_else(|| io::Error::other("Track unavailable."))?;
                    library.add(index, track)?;
                }
                Remove => library.remove(index, pos)?,
                Reorder if selected < 0 => library.move_list(pos, to as usize)?,
                Reorder => library.move_track(index, pos, to as usize)?,
                Play => {
                    if let Some(list) = library.lists().get(index)
                        && pos < list.tracks.len()
                    {
                        play(&list.name, &list.tracks, pos);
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
        apply().unwrap_or_else(|error| {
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
