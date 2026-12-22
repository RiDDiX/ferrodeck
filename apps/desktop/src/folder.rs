use ferrodeck_audio::cue;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Weak,
};

pub use ferrodeck_providers::AUDIO;

pub const EMPTY: &str = "No playable files found.";
const UNREADABLE: &str = "Some folders could not be read.";
const TOO_LARGE: &str = "Folder too large. Choose a smaller folder.";

pub type Scan = Result<(Vec<PathBuf>, bool), &'static str>;

/// Replace the files that a CUE sheet divides by its tracks.
pub fn divide(files: &mut Vec<PathBuf>) {
    let sheets = files.extract_if(.., |p| cue::is_sheet(p));
    let mut parts = Vec::new();
    let mut divided = HashSet::new();
    for sheet in sheets.collect::<Vec<_>>() {
        let found = cue::parts(&sheet);
        // Several sheets may tell about one file.
        if found
            .iter()
            .all(|(_, p)| p.file.is_file() && !divided.contains(&p.file))
        {
            for (path, part) in found {
                divided.insert(part.file);
                parts.push(path);
            }
        }
    }
    if !divided.is_empty() {
        files.retain(|p| !divided.contains(p));
        files.append(&mut parts);
    }
}

fn playable(path: &Path) -> bool {
    (path.extension()).is_some_and(|ext| AUDIO.iter().any(|a| ext.eq_ignore_ascii_case(a)))
}

pub fn scan_all(paths: &[PathBuf], live: &Weak<()>) -> Scan {
    let mut files = Vec::new();
    let mut skipped = false;
    for path in paths {
        if path.is_dir() {
            let (found, missed) = match scan(path, live) {
                Err(error) if paths.len() == 1 => return Err(error),
                Err(_) => (Vec::new(), true),
                Ok(found) => found,
            };
            files.extend(found);
            skipped |= missed;
        } else if playable(path) || cue::is_sheet(path) {
            files.push(path.clone());
        }
    }
    divide(&mut files);
    if files.is_empty() {
        return Err(EMPTY);
    }
    Ok((files, skipped))
}

pub fn scan(root: &Path, live: &Weak<()>) -> Scan {
    scan_up_to(root, live, 10_000)
}

pub fn scan_up_to(root: &Path, live: &Weak<()>, most: usize) -> Scan {
    if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(UNREADABLE);
    }
    // Keep only the open ancestors, even on a share with many empty directories.
    let mut stack = vec![fs::read_dir(root).map_err(|_| UNREADABLE)?];
    let mut files = Vec::new();
    let mut bytes = 0;
    let mut skipped = false;
    while let Some(entries) = stack.last_mut() {
        if live.strong_count() == 0 {
            return Err("Cancelled");
        }
        let Some(entry) = entries.next() else {
            stack.pop();
            continue;
        };
        let Ok((path, kind)) = entry.and_then(|e| Ok((e.path(), e.file_type()?))) else {
            skipped = true;
            continue;
        };
        if kind.is_dir() {
            if stack.len() >= 64 {
                return Err(TOO_LARGE);
            }
            match fs::read_dir(path) {
                Ok(children) => stack.push(children),
                Err(_) => skipped = true,
            }
        } else if kind.is_file() && (playable(&path) || cue::is_sheet(&path)) {
            if path.to_str().is_none() {
                skipped = true;
                continue;
            }
            bytes += path.as_os_str().len();
            if files.len() == most || bytes > most * 400 {
                return Err(TOO_LARGE);
            }
            files.push(path);
        }
    }
    divide(&mut files);
    if files.is_empty() {
        return Err(if skipped { UNREADABLE } else { EMPTY });
    }
    files.sort_unstable();
    Ok((files, skipped))
}

#[test]
fn folders_are_sorted_filtered_and_cancellable() {
    use std::sync::Arc;
    let root = std::env::temp_dir().join(format!("ferrodeck-folder-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let live = Arc::new(());
    let token = Arc::downgrade(&live);
    fs::write(root.join("cover.jpg"), []).unwrap();
    assert_eq!(scan(&root, &token), Err("No playable files found."));
    let album = root.join("album");
    fs::create_dir(&album).unwrap();
    let track = album.join("intro.FLAC");
    let last = root.join("last.mp3");
    fs::write(&last, []).unwrap();
    fs::write(&track, []).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&root, album.join("loop")).unwrap();
        std::os::unix::fs::symlink(&track, root.join("alias.flac")).unwrap();
    }
    assert_eq!(scan(&root, &token), Ok((vec![track.clone(), last], false)));
    let sheet = "FILE \"last.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n\
        TRACK 02 AUDIO\nINDEX 01 00:02:00\n";
    fs::write(root.join("last.cue"), sheet).unwrap();
    let parts = ["01", "02"].map(|n| root.join("last.cue").join(n));
    let all = vec![track.clone(), parts[0].clone(), parts[1].clone()];
    assert_eq!(scan(&root, &token), Ok((all, false)));
    drop(live);
    assert_eq!(scan(&root, &token), Err("Cancelled"));
    fs::remove_dir_all(&root).unwrap();
}
