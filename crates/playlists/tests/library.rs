use ferrodeck_playlists::{Format, Library, MAX_BYTES, Track};
use std::{fs, path::Path};
use tempfile::tempdir;

fn song(provider: &str, id: &str) -> Track {
    Track {
        provider: provider.into(),
        id: id.into(),
        title: "Licht, Luft - Live".into(),
        artist: "Ada - Duo".into(),
        album: "Überall".into(),
        duration: Some(193),
        ..Track::default()
    }
}

#[test]
fn edits_are_ordered_and_durable() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("data/playlists.json");
    let mut store = Library::open(&path).unwrap();
    assert!(Library::open(&path).is_err());
    let first = store.create("Morning").unwrap();
    let second = store.create("Evening").unwrap();
    store.rename(first, "Night").unwrap();
    let a = song("Plex", "1");
    let b = song("Jellyfin", "1");
    for track in [&a, &b, &a] {
        store.add(first, track.clone()).unwrap();
    }
    store.move_track(first, 1, 0).unwrap();
    store.remove(first, 1).unwrap();
    store.move_list(first, second).unwrap();
    assert_eq!(store.lists()[first].name, "Evening");
    store.delete(first).unwrap();
    drop(store);
    let store = Library::open(path).unwrap();
    assert_eq!(store.lists().len(), 1);
    assert_eq!(store.lists()[0].name, "Night");
    assert_eq!(store.lists()[0].tracks, [b, a]);
}

#[test]
fn create_and_save_is_atomic_and_undo_preserves_existing_entries() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("lists.json");
    let mut store = Library::open(&path).unwrap();
    let a = song("Plex-a", "1");
    let b = song("Plex-b", "1");
    assert!(store.create_with_track("Mix", song("Plex", "")).is_err());
    assert!(!path.exists());
    let i = store.create_with_track(" Mix ", a.clone()).unwrap();
    assert_eq!(store.lists()[i].name, "Mix");
    assert!(store.lists()[i].includes(&a));
    assert!(!store.lists()[i].includes(&b));
    let mut renamed = a.clone();
    renamed.title.clear();
    assert_eq!(store.membership(&[b.clone(), renamed]), [false, true]);
    store.add(i, a.clone()).unwrap();
    assert!(store.undo_add(i, &b, false).is_err());
    assert!(store.undo_add(i, &a, true).is_err());
    store.undo_add(i, &a, false).unwrap();
    drop(store);
    let mut reopened = Library::open(path).unwrap();
    assert_eq!(reopened.lists()[i].tracks, std::slice::from_ref(&a));
    reopened.undo_add(i, &a, true).unwrap();
    assert!(reopened.lists().is_empty());
}

#[test]
fn mixed_playlists_round_trip_without_an_account() {
    let dir = tempdir().unwrap();
    let mut store = Library::open(dir.path().join("lists.json")).unwrap();
    let idx = store.create("Musik für unterwegs").unwrap();
    let local = Track {
        path: "Keine Wolken 雲.flac".into(),
        title: "Heute - Morgen".into(),
        ..Track::default()
    };
    store.add(idx, local).unwrap();
    store.add(idx, song("Jellyfin:1", "abc&d=3 ü")).unwrap();
    store.add(idx, song("Plex", "/parts/1/audio.mp3")).unwrap();
    for format in [Format::Json, Format::M3u8] {
        let data = store.export(idx, format).unwrap();
        if matches!(format, Format::M3u8) {
            assert!(data.starts_with("#EXTM3U\n"));
            assert!(data.contains("#EXTINF:193,Ada - Duo - Licht, Luft - Live\n"));
        }
        let imported = store
            .import(format, &data, "Fallback", Path::new(""), &[])
            .unwrap();
        assert_eq!(store.lists()[idx], store.lists()[imported]);
    }
}

#[test]
fn relative_paths_file_uris_and_bom() {
    let dir = tempdir().unwrap();
    let mut store = Library::open(dir.path().join("lists.json")).unwrap();
    let file = dir.path().join("Wie schön.flac");
    let uri = url::Url::from_file_path(&file).unwrap();
    let data =
        format!("\u{feff}#EXTM3U\r\n#EXTINF:25.5,Ada - Licht, Luft\r\nWie schön.flac\r\n{uri}");
    store
        .import(Format::M3u8, &data, "Local", dir.path(), &[])
        .unwrap();
    let list = &store.lists()[0];
    assert_eq!(list.name, "Local");
    assert_eq!(list.tracks[0].artist, "Ada");
    assert_eq!(list.tracks[0].title, "Licht, Luft");
    assert_eq!(list.tracks[0].duration, Some(25));
    assert_eq!(list.tracks[0].path, file.to_str().unwrap());
    assert_eq!(list.tracks[1].path, list.tracks[0].path);
    assert!(list.tracks[1].artist.is_empty());
}

#[test]
fn exact_ids_win_and_ambiguous_metadata_is_preserved() {
    let dir = tempdir().unwrap();
    let mut store = Library::open(dir.path().join("lists.json")).unwrap();
    let mut old = song("Plex", "1");
    old.title = " LICHT, LUFT - live ".into();
    let mut duplicate = song("Jellyfin", "1");
    let unique = song("Navidrome", "2");
    assert_eq!(old.resolve(&[duplicate.clone(), old.clone()]), Some(&old));
    assert!(old.resolve(std::slice::from_ref(&duplicate)).is_none());
    let missing = Track {
        path: "missing.flac".into(),
        title: old.title.clone(),
        ..Default::default()
    };
    assert!(
        missing
            .resolve(&[duplicate.clone(), unique.clone()])
            .is_none()
    );
    let idx = store.create("Live").unwrap();
    store.add(idx, old).unwrap();
    let data = store.export(idx, Format::Json).unwrap();
    duplicate.album = "Studioversion".into();
    let imported = store
        .import(Format::Json, &data, "", dir.path(), &[duplicate, unique])
        .unwrap();
    let found = &store.lists()[imported].tracks[0];
    assert_eq!(found.provider, "Plex");
    assert_eq!(found.id, "1");
}

#[test]
fn rejected_changes_leave_disk_and_memory_intact() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("lists.json");
    let mut store = Library::open(&path).unwrap();
    store.create("Alt").unwrap();
    let before = fs::read(&path).unwrap();
    assert!(store.rename(0, " ").is_err());
    assert!(store.delete(1).is_err());
    assert!(store.move_track(0, 0, 0).is_err());
    assert!(store.add(0, song("Plex", "a\n#EXTINF:1")).is_err());
    for (format, input) in [
        (Format::Json, "{}"),
        (Format::M3u8, "#EXTM3U\n#EXTINF:1,Fehlt"),
        (Format::M3u8, "https://example.test/stream?token=redacted"),
        (Format::M3u8, "file://remote.example/song.flac"),
        (Format::M3u8, "ferrodeck://track?id=1"),
        (Format::Json, &"x".repeat(MAX_BYTES + 1)),
    ] {
        assert!(store.import(format, input, "New", dir.path(), &[]).is_err());
    }
    assert_eq!(store.lists().len(), 1);
    assert_eq!(store.lists()[0].name, "Alt");
    assert_eq!(fs::read(&path).unwrap(), before);
    drop(store);
    fs::write(&path, "abgebrochen").unwrap();
    assert!(Library::open(&path).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "abgebrochen");
}

#[test]
fn existing_local_files_take_precedence_over_matching_remote_tags() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("song.flac");
    let mut store = Library::open(dir.path().join("lists.json")).unwrap();
    fs::write(&path, "audio").unwrap();
    let remote = song("Plex", "1");
    let input =
        "#EXTM3U\n#EXTINF:193,Ada - Duo - Licht, Luft - Live\n#EXTART:Ada - Duo\nsong.flac\n";
    store
        .import(
            Format::M3u8,
            input,
            "Musik",
            dir.path(),
            std::slice::from_ref(&remote),
        )
        .unwrap();
    let local = &store.lists()[0].tracks[0];
    assert_eq!(local.path, path.to_str().unwrap());
    assert!(local.provider.is_empty());
    assert!(local.resolve(std::slice::from_ref(&remote)).is_none());
    fs::remove_file(&path).unwrap();
    assert_eq!(local.resolve(std::slice::from_ref(&remote)), Some(&remote));
}

#[test]
fn exporting_never_replaces_the_library_file() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("lists.json");
    let mut store = Library::open(&path).unwrap();
    let index = store.create("Favoriten").unwrap();
    let target = dir.path().join("favoriten.m3u8");
    store.export_file(index, Format::M3u8, &target).unwrap();
    assert_eq!(
        fs::read_to_string(target).unwrap(),
        "#EXTM3U\n#PLAYLIST:Favoriten\n"
    );
    assert!(store.export_file(index, Format::Json, &path).is_err());
    drop(store);
    assert_eq!(Library::open(path).unwrap().lists()[0].name, "Favoriten");
}

#[test]
fn compact_json_input_is_bounded_before_materializing_all_tracks() {
    let dir = tempdir().unwrap();
    let mut store = Library::open(dir.path().join("lists.json")).unwrap();
    let data = format!(r#"{{"name":"x","tracks":[{}{{}}]}}"#, "{},".repeat(20_000));
    let err = store
        .import(Format::Json, &data, "", dir.path(), &[])
        .unwrap_err();
    assert!(err.to_string().contains("Too many playlist entries"));
    assert!(store.lists().is_empty());
}
