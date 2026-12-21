use super::*;
use std::io::Cursor;
use std::thread;

fn cache(limit: u64) -> (tempfile::TempDir, Cache) {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path()).unwrap();
    cache.configure(limit, true).unwrap();
    (dir, cache)
}

fn play(cache: &Cache, id: &str, data: &[u8]) {
    let mut stream = cache.record(
        "source",
        id,
        Some(data.len() as u64),
        "audio/flac",
        Cursor::new(data),
    );
    assert_eq!(
        io::copy(&mut stream, &mut io::sink()).unwrap(),
        data.len() as u64
    );
}

#[test]
fn shared_lru_survives_restart_and_shrinking_the_limit() {
    let (dir, store) = cache(8);
    assert!(Cache::open(dir.path()).is_err());
    play(&store, "a", b"aaaa");
    store.cover("source", "a", || Ok(b"art".to_vec())).unwrap();
    // Simulate an older file on filesystems with coarse timestamps.
    let key = key("source", "a", Some(512));
    let path = store.0.lock().unwrap().entries[&key].path.clone();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(
            SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(60 * 60 * 24 * 365 * 40),
        )
        .unwrap();
    drop(store);
    let store = Cache::open(dir.path()).unwrap();
    assert_eq!(
        store.usage(),
        Usage {
            limit: 8,
            automatic: true,
            audio: 4,
            covers: 3
        }
    );
    assert!(store.audio("another", "a").is_none());
    play(&store, "b", b"bb");
    assert_eq!(store.usage().covers, 0);
    let (file, len, mime) = store.audio("source", "a").unwrap();
    assert_eq!((len, mime), (4, "audio/flac"));
    store.configure(4, false).unwrap();
    assert!(store.audio("source", "b").is_none());
    assert_eq!(store.usage().audio, 4);
    store.configure(0, true).unwrap();
    assert_eq!(store.usage().audio, 0);
    assert!(store.audio("source", "a").is_none());
    assert_eq!(io::read_to_string(file).unwrap(), "aaaa");
}

#[test]
fn thumbnails_keep_their_own_size_and_account() {
    let (_dir, store) = cache(1024);
    for (account, size, data) in [("a", 88, 1), ("a", 160, 2), ("b", 88, 3)] {
        store
            .thumbnail(account, "art", size, || Ok(vec![data]))
            .unwrap();
    }
    assert_eq!(store.cover("a", "art", || Ok(vec![4])).unwrap(), [4]);
    assert_eq!(store.thumbnail("a", "art", 88, || panic!()).unwrap(), [1]);
}

#[test]
fn disabled_oversized_manual_and_unknown_length() {
    let (_dir, store) = cache(0);
    play(&store, "a", b"abcd");
    assert_eq!(store.usage().audio, 0);
    store.configure(3, false).unwrap();
    play(&store, "a", b"abc");
    assert_eq!(store.usage().audio, 0);
    store.cover("source", "id", || Ok(b"art".to_vec())).unwrap();
    assert_eq!(
        store
            .cover("source", "id", || panic!("Network access"))
            .unwrap(),
        b"art"
    );
    store.configure(3, true).unwrap();
    play(&store, "a", b"abcd");
    assert_eq!(store.usage().covers, 3);
    let mut stream = store.record("source", "id", None, "audio/ogg", Cursor::new(b"abc"));
    stream.read_exact(&mut [0; 3]).unwrap();
    assert_eq!(store.usage().audio, 3);
    assert!(store.audio("source", "id").is_none());
    assert_eq!(stream.read(&mut []).unwrap(), 0);
    assert!(store.audio("source", "id").is_none());
    assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    assert_eq!(store.audio("source", "id").unwrap().2, "audio/ogg");
}

#[test]
fn seeks_and_overlapping_reads_never_publish_holes() {
    let (_dir, store) = cache(12);
    let mut stream = store.record(
        "s",
        "a",
        Some(12),
        "audio/ogg",
        Cursor::new(b"abcdefghijkl"),
    );
    for offset in [0, 8, 7, 0, 6] {
        stream.seek(SeekFrom::Start(offset)).unwrap();
        stream.read_exact(&mut [0; 4]).unwrap();
        assert!(store.audio("s", "a").is_none());
    }
    stream.seek(SeekFrom::Start(3)).unwrap();
    stream.read_exact(&mut [0; 4]).unwrap();
    let (file, _, _) = store.audio("s", "a").unwrap();
    assert_eq!(io::read_to_string(file).unwrap(), "abcdefghijkl");
    assert_eq!(store.usage().audio, 12);
}

#[test]
fn clear_invalidates_pending_writes_and_allows_new_downloads() {
    let (_dir, store) = cache(10);
    let mut old = store.record("source", "a", Some(4), "audio/ogg", Cursor::new(b"abcd"));
    old.read_exact(&mut [0; 2]).unwrap();
    assert_eq!(store.usage().audio, 2);
    assert!(store.audio("source", "a").is_none());
    store.clear().unwrap();
    assert_eq!(store.usage().audio, 0);
    play(&store, "a", b"new");
    assert_eq!(io::read_to_string(old).unwrap(), "cd");
    let (file, _, _) = store.audio("source", "a").unwrap();
    assert_eq!(io::read_to_string(file).unwrap(), "new");
}

#[test]
fn interrupted_and_truncated_files_are_not_hits() {
    let (dir, store) = cache(12);
    let mut stream = store.record("s", "a", Some(12), "audio/ogg", Cursor::new(b"short"));
    assert_eq!(io::read_to_string(&mut stream).unwrap(), "short");
    drop(stream);
    assert_eq!(store.usage().audio, 0);
    play(&store, "a", b"abcdef");
    let path = store.0.lock().unwrap().entries[&key("source", "a", None)]
        .path
        .clone();
    fs::write(&path, "abc").unwrap();
    fs::write(path.with_extension("part"), "orphan").unwrap();
    fs::write(dir.path().join("unrelated"), "keep").unwrap();
    drop(store);
    let store = Cache::open(dir.path()).unwrap();
    assert!(store.audio("source", "a").is_none());
    assert!(!path.with_extension("part").exists());
    assert!(dir.path().join("unrelated").exists());
    assert_eq!(store.usage().audio, 0);
}

#[test]
fn concurrent_reads_and_eviction_are_bounded() {
    let (_dir, store) = cache(32);
    thread::scope(|scope| {
        for i in 0..8 {
            let cache = store.clone();
            scope.spawn(move || {
                for j in 0..16 {
                    let id = (j % 7).to_string();
                    play(&cache, &id, b"abcd");
                    cache
                        .cover("s", &i.to_string(), || Ok(b"art".to_vec()))
                        .unwrap();
                    let usage = cache.usage();
                    assert!(usage.audio + usage.covers <= usage.limit);
                }
            });
        }
    });
    let usage = store.usage();
    assert!(usage.audio + usage.covers > 0);
}
