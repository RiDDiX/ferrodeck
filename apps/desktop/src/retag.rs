//! Changes the tags inside a file of this device.
use crate::{
    PlayerWindow, TagForm, TagPanel,
    playback::{Catalog, Command},
    tags,
};
use ferrodeck_providers::{Release, find_releases};
use lofty::{
    config::WriteOptions,
    file::TaggedFileExt,
    probe::Probe,
    tag::{Accessor, ItemKey, Tag, TagExt, items::Timestamp},
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc::Sender},
    thread,
};

const UNSUPPORTED: &str = "The tags of this file type cannot be changed.";

fn form(path: &Path) -> TagForm {
    let tags = tags::read(path, false).unwrap_or_default();
    let text = |value: Option<String>| value.unwrap_or_default().into();
    let number = |value: Option<u32>| value.map(|n| n.to_string()).unwrap_or_default().into();
    TagForm {
        title: text(tags.title),
        artist: text(tags.artist),
        album: text(tags.album),
        album_artist: text(tags.album_artist),
        genre: text(tags.genre),
        year: text(tags.year),
        number: number(tags.number),
        disc: number(tags.disc),
    }
}

/// Only what differs from `old` changes, so everything the form cannot show stays.
fn fill(tag: &mut Tag, old: &TagForm, new: &TagForm) -> Result<(), &'static str> {
    macro_rules! text {
        ($field:ident, $set:ident, $remove:ident) => {
            if old.$field != new.$field {
                match new.$field.trim() {
                    "" => tag.$remove(),
                    text => tag.$set(text.to_owned()),
                }
            }
        };
    }
    macro_rules! number {
        ($field:ident, $set:ident, $remove:ident) => {
            if old.$field != new.$field {
                match new.$field.trim() {
                    "" => tag.$remove(),
                    text => tag.$set(text.parse().map_err(|_| "Enter only digits.")?),
                }
            }
        };
    }
    number!(number, set_track, remove_track);
    number!(disc, set_disk, remove_disk);
    if old.year != new.year {
        tag.remove_date();
        tag.remove_key(ItemKey::Year);
        let year = new.year.trim();
        if !year.is_empty() {
            let year = year
                .parse()
                .ok()
                .filter(|y| (1..=9999).contains(y))
                .ok_or("Enter only digits.")?;
            tag.set_date(Timestamp {
                year,
                ..Timestamp::default()
            });
        }
    }
    text!(title, set_title, remove_title);
    text!(artist, set_artist, remove_artist);
    text!(album, set_album, remove_album);
    text!(genre, set_genre, remove_genre);
    if old.album_artist != new.album_artist {
        tag.remove_key(ItemKey::AlbumArtist);
        let artist = new.album_artist.trim();
        if !artist.is_empty() {
            tag.insert_text(ItemKey::AlbumArtist, artist.to_owned());
        }
    }
    Ok(())
}

/// Change a copy, and put it in the place of the file only when it is complete.
fn write(path: &Path, old: &TagForm, new: &TagForm) -> Result<(), String> {
    let text = |error: std::io::Error| error.to_string();
    // A link stays a link.
    let path = &path.canonicalize().map_err(text)?;
    let folder = path.parent().ok_or(UNSUPPORTED)?;
    let probe = Probe::open(path).and_then(|p| Ok(p.guess_file_type()?));
    let file = probe.and_then(Probe::read).map_err(|_| UNSUPPORTED)?;
    let kind = file.primary_tag_type();
    let mut tag = match file.primary_tag().or_else(|| file.first_tag()) {
        Some(tag) => tag.clone(),
        None => Tag::new(kind),
    };
    tag.re_map(kind);
    fill(&mut tag, old, new)?;
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    let copy = tempfile::Builder::new()
        .prefix(".ferrodeck-")
        .suffix(&format!(".{extension}"))
        .tempfile_in(folder)
        .map_err(text)?
        .into_temp_path();
    fs::copy(path, &copy).map_err(text)?;
    tag.save_to_path(&copy, WriteOptions::default())
        .map_err(|_| UNSUPPORTED)?;
    let same = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() < 1.,
        (a, b) => a.is_some() == b.is_some(),
    };
    let length = |path: &Path| tags::read(path, false).and_then(|t| t.seconds);
    if !same(length(path), length(&copy)) {
        return Err(UNSUPPORTED.into());
    }
    fs::File::options()
        .write(true)
        .open(&copy)
        .and_then(|f| f.sync_all())
        .map_err(text)?;
    copy.persist(path).map_err(|e| e.error.to_string())
}

fn row(release: Release) -> TagForm {
    let number = |value: Option<u32>| value.map(|n| n.to_string()).unwrap_or_default().into();
    TagForm {
        title: release.title.into(),
        artist: release.artist.into(),
        album: release.album.into(),
        album_artist: release.album_artist.into(),
        genre: Default::default(),
        year: release.year.into(),
        number: number(release.number),
        disc: number(release.disc),
    }
}

pub fn bind(ui: &PlayerWindow, catalog: Arc<Catalog>, tx: Arc<Sender<Command>>) {
    let panel = ui.global::<TagPanel>();
    let editing = Arc::new(Mutex::new((PathBuf::new(), TagForm::default())));
    panel.on_edit({
        let (weak, editing) = (ui.as_weak(), editing.clone());
        move |row| {
            let track = catalog.track(row).unwrap_or_default();
            let (Some(ui), true) = (weak.upgrade(), track.provider.is_empty()) else {
                return;
            };
            let path = PathBuf::from(&track.path);
            let form = form(&path);
            let panel = ui.global::<TagPanel>();
            panel.set_file(track.path.into());
            panel.set_form(form.clone());
            panel.set_found(Default::default());
            panel.set_status(Default::default());
            panel.set_busy(false);
            panel.set_open(true);
            *editing.lock().unwrap() = (path, form);
        }
    });
    // An answer for a file that is no longer open must not show up.
    let answer = {
        let editing = editing.clone();
        move |weak: slint::Weak<PlayerWindow>,
              path: PathBuf,
              show: Box<dyn FnOnce(&TagPanel) + Send>| {
            let editing = editing.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let panel = ui.global::<TagPanel>();
                if panel.get_open() && editing.lock().unwrap().0 == path {
                    panel.set_busy(false);
                    show(&panel);
                }
            });
        }
    };
    panel.on_look_up({
        let (weak, editing, answer) = (ui.as_weak(), editing.clone(), answer.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let panel = ui.global::<TagPanel>();
            panel.set_busy(true);
            panel.set_status(Default::default());
            let form = panel.get_form();
            let path = editing.lock().unwrap().0.clone();
            let (weak, answer) = (weak.clone(), answer.clone());
            thread::spawn(move || {
                let found = find_releases(&form.title, &form.artist, &form.album);
                answer(
                    weak,
                    path,
                    Box::new(move |panel| match found {
                        Ok(found) if !found.is_empty() => {
                            let rows: Vec<_> = found.into_iter().map(row).collect();
                            panel.set_found(ModelRc::new(VecModel::from(rows)));
                        }
                        Ok(_) => panel.set_status("No results".into()),
                        Err(error) => panel.set_status(error.into()),
                    }),
                );
            });
        }
    });
    panel.on_choose({
        let weak = ui.as_weak();
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let panel = ui.global::<TagPanel>();
            if let Some(mut row) = usize::try_from(index)
                .ok()
                .and_then(|i| panel.get_found().row_data(i))
            {
                let form = panel.get_form();
                row.genre = form.genre;
                for (new, old) in [
                    (&mut row.year, form.year),
                    (&mut row.number, form.number),
                    (&mut row.disc, form.disc),
                ] {
                    if new.is_empty() {
                        *new = old;
                    }
                }
                panel.set_form(row);
            }
            panel.set_found(Default::default());
        }
    });
    let weak = ui.as_weak();
    panel.on_save(move || {
        let Some(ui) = weak.upgrade() else { return };
        let panel = ui.global::<TagPanel>();
        let form = panel.get_form();
        let (path, old) = editing.lock().unwrap().clone();
        if form == old {
            panel.set_open(false);
            return;
        }
        panel.set_busy(true);
        let (weak, tx, answer) = (weak.clone(), tx.clone(), answer.clone());
        thread::spawn(move || {
            let result = write(&path, &old, &form);
            if result.is_ok() {
                let _ = tx.send(Command::Retagged(path.clone()));
            }
            answer(
                weak,
                path,
                Box::new(move |panel| match result {
                    Ok(()) => panel.set_open(false),
                    Err(error) => panel.set_status(error.into()),
                }),
            );
        });
    });
}

#[test]
fn only_changed_fields_are_written_and_a_refusal_keeps_the_file() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.wav");
    let mut wav = b"RIFF\x24\x7d\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    wav.extend(8000u32.to_le_bytes());
    wav.extend(16_000u32.to_le_bytes());
    wav.extend(b"\x02\0\x10\0data\0\x7d\0\0");
    wav.extend([0; 32_000]);
    fs::write(&path, wav).unwrap();
    let empty = TagForm::default();
    let first = TagForm {
        title: "Größe".into(),
        artist: "Band".into(),
        album_artist: "Various".into(),
        year: "1999".into(),
        number: "7".into(),
        ..TagForm::default()
    };
    write(&path, &empty, &first).unwrap();
    assert_eq!(form(&path), first);
    let second = TagForm {
        title: "New".into(),
        year: Default::default(),
        ..first.clone()
    };
    write(&path, &first, &second).unwrap();
    assert_eq!(form(&path), second);
    let wrong = TagForm {
        number: "7a".into(),
        ..second.clone()
    };
    let before = fs::read(&path).unwrap();
    assert!(write(&path, &second, &wrong).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    let other = folder.path().join("b.flac");
    fs::write(&other, "no sound").unwrap();
    assert!(write(&other, &empty, &first).is_err());
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
}
