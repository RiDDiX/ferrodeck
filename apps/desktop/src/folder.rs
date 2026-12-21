use std::{
    fs,
    path::{Path, PathBuf},
    sync::Weak,
};

pub const AUDIO: &[&str] = &["flac", "mp3", "ogg", "wav", "m4a", "m4b", "mp4", "aac"];

const UNREADABLE: &str = "Some folders could not be read.";
const TOO_LARGE: &str = "Folder too large. Choose a smaller folder.";

pub type Scan = Result<(Vec<PathBuf>, bool), &'static str>;

pub fn scan(root: &Path, live: &Weak<()>) -> Scan {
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
        } else if kind.is_file()
            && let Some(ext) = path.extension()
            && AUDIO
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        {
            if path.to_str().is_none() {
                skipped = true;
                continue;
            }
            bytes += path.as_os_str().len();
            if files.len() == 10_000 || bytes > 4 * 1024 * 1024 {
                return Err(TOO_LARGE);
            }
            files.push(path);
        }
    }
    if files.is_empty() {
        return Err(if skipped {
            UNREADABLE
        } else {
            "No playable files found."
        });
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
    assert_eq!(scan(&root, &token), Ok((vec![track, last], false)));
    drop(live);
    assert_eq!(scan(&root, &token), Err("Cancelled"));
    fs::remove_dir_all(&root).unwrap();
}
