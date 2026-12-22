//! The music folders of this device: reading their tags and keeping the list.
use crate::{
    LocalPanel, PlayerWindow, RadioPanel, folder, media,
    playback::Command,
    state::Store,
    tags::{self, Tags},
};
use ferrodeck_audio::cue;
use ferrodeck_providers::{Local, LocalTrack};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc::Sender,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MOST: usize = 200_000;
/// Tags of files on a disk or a share arrive faster in parallel.
const READERS: usize = 4;

pub fn cover(path: &Path, size: u32) -> Option<Vec<u8>> {
    let data = tags::read(path, true)
        .and_then(|tags| tags.picture)
        .or_else(|| media::folder_picture(path))?;
    media::jpeg(&data, size)
}

fn stamp(time: io::Result<SystemTime>) -> u64 {
    let since = time.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    since.map_or(0, |d| d.as_secs())
}

#[allow(clippy::field_reassign_with_default)]
fn read(path: &str, size: u64, modified: u64) -> LocalTrack {
    let tags = tags::read(Path::new(path), false).unwrap_or_default();
    let Tags {
        title,
        artist,
        album_artist,
        album,
        genre,
        disc,
        number,
        year,
        ..
    } = tags;
    let mut track = LocalTrack::default();
    track.path = path.into();
    track.size = size;
    track.modified = modified;
    track.title = (title.filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| media::file_entry(Path::new(path)).title);
    track.artist = artist.unwrap_or_default();
    track.album_artist = album_artist.unwrap_or_default();
    track.album = album.unwrap_or_default();
    track.genre = genre.unwrap_or_default();
    track.disc = disc.unwrap_or(0);
    track.number = number.unwrap_or(0);
    track.year = year.and_then(|y| y.parse().ok()).unwrap_or(0);
    track
}

/// Read what is new or changed. Folders that cannot be read keep their files.
fn scan(
    folders: &[PathBuf],
    known: &[LocalTrack],
    live: &Weak<()>,
    progress: impl Fn(usize) + Sync,
) -> Option<Vec<LocalTrack>> {
    let by_path: HashMap<_, _> = known.iter().map(|t| (t.path.as_str(), t)).collect();
    let mut paths = HashSet::new();
    for root in folders {
        match folder::scan_up_to(root, live, MOST) {
            Ok((files, _)) => {
                paths.extend(
                    files
                        .into_iter()
                        .filter_map(|p| p.into_os_string().into_string().ok()),
                );
            }
            Err(folder::EMPTY) => {}
            Err(_) if live.strong_count() == 0 => return None,
            Err(_) => {
                let kept = known
                    .iter()
                    .filter(|t| Path::new(&t.path).starts_with(root));
                paths.extend(kept.map(|t| t.path.clone()));
            }
        }
    }
    let paths: Vec<_> = paths.into_iter().collect();
    let first = known.is_empty();
    let started = stamp(Ok(SystemTime::now()));
    let next = AtomicUsize::new(0);
    let found = Mutex::new(Vec::with_capacity(paths.len()));
    thread::scope(|scope| {
        for _ in 0..READERS.min(paths.len()) {
            scope.spawn(|| {
                let mut read_here = Vec::new();
                while let Some(path) = paths.get(next.fetch_add(1, Relaxed)) {
                    if live.strong_count() == 0 {
                        return;
                    }
                    let old = by_path.get(path.as_str());
                    let track = match fs::metadata(cue::holder(Path::new(path))) {
                        Ok(file) => {
                            let (size, modified) = (file.len(), stamp(file.modified()));
                            match old {
                                Some(t) if (t.size, t.modified) == (size, modified) => (*t).clone(),
                                old => {
                                    let mut track = read(path, size, modified);
                                    // All files are new at first. Their age is a better guess.
                                    track.added = match old {
                                        Some(t) => t.added,
                                        None if first => modified,
                                        None => started,
                                    };
                                    track
                                }
                            }
                        }
                        Err(_) => match old {
                            Some(t) => (*t).clone(),
                            None => continue,
                        },
                    };
                    read_here.push(track);
                    progress(paths.len());
                }
                found.lock().unwrap().append(&mut read_here);
            });
        }
    });
    let mut found = found.into_inner().unwrap();
    found.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    (live.strong_count() > 0).then_some(found)
}

/// Show the folders, and how many files they hold.
pub fn show(ui: &slint::Weak<PlayerWindow>, store: &Store, count: usize, scanning: bool) {
    let folders = store.settings().folders;
    let _ = ui.upgrade_in_event_loop(move |ui| {
        let panel = ui.global::<LocalPanel>();
        let names = folders.iter().map(|p| p.to_string_lossy().as_ref().into());
        panel.set_folders(ModelRc::new(VecModel::from(
            names.collect::<Vec<SharedString>>(),
        )));
        panel.set_count(count as i32);
        panel.set_scanning(scanning);
    });
}

/// Load the last list at once, then look for changes.
pub fn load(tx: std::sync::Weak<Sender<Command>>, store: Arc<Store>, local: Arc<Local>) {
    thread::spawn(move || {
        let (tracks, marks) = store.library();
        local.mark(marks);
        local.set(tracks);
        if let Some(tx) = tx.upgrade() {
            let _ = tx.send(Command::Shelf);
        }
    });
}

pub fn rescan(
    ui: slint::Weak<PlayerWindow>,
    tx: std::sync::Weak<Sender<Command>>,
    store: Arc<Store>,
    local: Arc<Local>,
    folders: Vec<PathBuf>,
    live: Weak<()>,
) {
    thread::spawn(move || {
        let known = local.tracks();
        show(&ui, &store, known.len(), true);
        let done = AtomicUsize::new(0);
        let told = Mutex::new(Instant::now());
        let progress = |_all: usize| {
            let count = done.fetch_add(1, Relaxed) + 1;
            let mut told = told.lock().unwrap();
            if told.elapsed() >= Duration::from_millis(500) {
                *told = Instant::now();
                let _ = ui.upgrade_in_event_loop(move |ui| {
                    ui.global::<LocalPanel>().set_count(count as i32);
                });
            }
        };
        let mut before: Vec<_> = known.iter().cloned().collect();
        before.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let Some(found) = scan(&folders, &before, &live, progress) else {
            return;
        };
        let count = found.len();
        let changed = found.len() != before.len()
            || (found.iter().zip(&before))
                .any(|(a, b)| (&a.path, a.size, a.modified) != (&b.path, b.size, b.modified));
        drop((before, known));
        if changed {
            let _ = store.save_library(&found);
            local.set(found);
        }
        show(&ui, &store, count, false);
        if changed && let Some(tx) = tx.upgrade() {
            let _ = tx.send(Command::Shelf);
        }
    });
}

pub fn bind(ui: &PlayerWindow, tx: Arc<Sender<Command>>, store: Arc<Store>) {
    let panel = ui.global::<LocalPanel>();
    show(&ui.as_weak(), &store, 0, false);
    let add = {
        let (tx, store) = (tx.clone(), store.clone());
        move |path: PathBuf| {
            store.edit(|s| {
                if !s.folders.contains(&path) {
                    s.folders.push(path);
                }
            });
            let _ = tx.send(Command::Rescan);
        }
    };
    panel.on_add({
        let (weak, add) = (ui.as_weak(), add.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let dialog = rfd::FileDialog::new().set_title(crate::tr(&ui, "Add folder"));
            if let Some(path) = dialog.pick_folder() {
                add(path);
            }
        }
    });
    panel.on_add_path(move |path| add(PathBuf::from(path.as_str())));
    panel.on_remove({
        let tx = tx.clone();
        move |index| {
            store.edit(|s| {
                if (index as usize) < s.folders.len() {
                    s.folders.remove(index as usize);
                }
            });
            let _ = tx.send(Command::Rescan);
        }
    });
    panel.on_rescan({
        let tx = tx.clone();
        move || {
            let _ = tx.send(Command::Rescan);
        }
    });
    panel.on_browse({
        let tx = tx.clone();
        move || {
            let _ = tx.send(Command::Browse("Local", String::new()));
        }
    });
    let radio = ui.global::<RadioPanel>();
    radio.on_open({
        let tx = tx.clone();
        move || {
            let _ = tx.send(Command::Radio(true));
            let _ = tx.send(Command::Browse("Radio", String::new()));
        }
    });
    radio.on_hide({
        let tx = tx.clone();
        move || {
            let _ = tx.send(Command::Radio(false));
        }
    });
    panel.on_cancel_downloads({
        let tx = tx.clone();
        move || {
            let _ = tx.send(Command::CancelDownloads);
        }
    });
    panel.on_remove_downloads(move || {
        let _ = tx.send(Command::RemoveDownloads);
    });
}

#[test]
fn only_changed_files_are_read_again_and_a_missing_drive_keeps_its_files() {
    let root = tempfile::tempdir().unwrap();
    let music = root.path().join("music");
    let drive = root.path().join("drive");
    fs::create_dir(&music).unwrap();
    fs::create_dir(&drive).unwrap();
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/tagged.mka");
    fs::copy(data, music.join("one.mka")).unwrap();
    fs::write(music.join("two.mp3"), "no tags").unwrap();
    fs::copy(data, drive.join("three.mka")).unwrap();
    let folders = [music.clone(), drive.clone(), music.clone()];
    let live = Arc::new(());
    let token = Arc::downgrade(&live);
    let first = scan(&folders, &[], &token, |all| assert_eq!(all, 3)).unwrap();
    let titles: Vec<_> = first.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(first.len(), 3);
    assert_eq!(titles[2], "two");
    assert!(!first[0].artist.is_empty() && first[0].added == first[0].modified);
    // Files with the same size and time are not opened.
    let mut known = first.clone();
    known[1].title = "Known".into();
    fs::remove_dir_all(&drive).unwrap();
    fs::write(music.join("two.mp3"), "changed").unwrap();
    fs::write(music.join("four.mp3"), "").unwrap();
    let second = scan(&folders, &known, &token, |_| ()).unwrap();
    let titles: Vec<_> = second.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(second.len(), 4);
    assert!(titles.contains(&"Known") && titles.contains(&"four"));
    drop(live);
    assert_eq!(scan(&folders, &known, &token, |_| ()), None);
    let picture = cover(Path::new(data), 32);
    assert_eq!(
        picture.is_some(),
        tags::read(Path::new(data), true).unwrap().picture.is_some()
    );
}
