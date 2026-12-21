use super::*;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::thread;

const JSON: &str = "application/json";

/// The same sign-in after a restart.
pub(super) fn reopened(session: Session) -> Session {
    let copy = restore(&session.credential().unwrap()).unwrap();
    assert_eq!(copy.cache_scope(), session.cache_scope());
    copy
}

pub(super) fn mock(
    responses: Vec<(&'static str, &str)>,
) -> (String, thread::JoinHandle<Vec<String>>) {
    mock_with(responses, |_| {})
}

pub(super) fn mock_with(
    responses: Vec<(&'static str, &str)>,
    mut before_reply: impl FnMut(usize) + Send + 'static,
) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/media", listener.local_addr().unwrap());
    let responses: Vec<_> = responses
        .into_iter()
        .map(|(mime, body)| (mime, body.to_owned()))
        .collect();
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        for (mime, body) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut header = String::new();
            while !header.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut header).unwrap(), 0);
            }
            let length = header
                .to_lowercase()
                .lines()
                .find_map(|line| {
                    line.strip_prefix("content-length: ")
                        .map(|s| s.parse().unwrap())
                })
                .unwrap_or(0);
            let mut data = vec![0; length];
            reader.read_exact(&mut data).unwrap();
            header.push_str(&String::from_utf8(data).unwrap());
            before_reply(requests.len());
            requests.push(header);
            let (status, size) = match mime {
                "application/xml" => ("207 Multi-Status", body.len()),
                "expired" => ("401 Unauthorized", body.len()),
                "bad-request" => ("400 Bad Request", body.len()),
                "redirect" => ("307 Temporary Redirect\r\nLocation: /wrong", body.len()),
                "audio/partial" => ("200 OK", body.len() + 1),
                "audio/large" => ("200 OK", 300 * 1024 * 1024),
                "audio/full-range" => (
                    "206 Partial Content\r\nContent-Range: bytes 0-5/6",
                    body.len(),
                ),
                "audio/interrupted" => (
                    "206 Partial Content\r\nContent-Range: bytes 0-5/6\r\nETag: \"a\"",
                    6,
                ),
                "audio/resumed" => (
                    "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nETag: \"a\"",
                    body.len(),
                ),
                "audio/range" => (
                    "206 Partial Content\r\nContent-Range: bytes 3-5/6",
                    body.len(),
                ),
                _ => ("200 OK", body.len()),
            };
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{body}").unwrap();
        }
        requests
    });
    (base, worker)
}

#[test]
fn registry_and_server_boundaries() {
    for name in ["OpenSubsonic", "WebDAV", "MPD"] {
        assert_eq!(SERVICES.iter().filter(|s| s.name == name).count(), 1);
    }
    assert!(
        SERVICES
            .iter()
            .any(|s| s.name == "Spotify" && s.url.is_none())
    );
    for server in [
        "http://media.invalid",
        "https://a:b@host",
        "https://host?key=value",
        "https://host/#key",
        "file:///tmp",
    ] {
        assert!(Server::new(server).is_err());
    }
    let (base, worker) = mock(vec![("redirect", "")]);
    assert!(begin(&base).err().unwrap().contains("Redirect"));
    assert_eq!(worker.join().unwrap().len(), 1);
}

#[test]
fn jellyfin_authorization_and_direct_play() {
    let (base, worker) = mock(vec![
        (JSON, r#"{"Code":"123456","Secret":"example"}"#),
        (JSON, r#"{"Authenticated":false}"#),
        (JSON, r#"{"Authenticated":true}"#),
        (JSON, r#"{"AccessToken":"dummy","User":{"Id":"abc"}}"#),
        (
            JSON,
            r#"{"Items":[{"Id":"123","Name":"Title","Artists":["Nord","Süd"],"AlbumId":"456",
                "IndexNumber":3,"ProductionYear":2020,"Genres":["Jazz","Soul"],
                "MediaStreams":[{"Type":"Video","BitDepth":8},{"Type":"Audio","BitDepth":24,"BitRate":960000}]}]}"#,
        ),
        ("image/jpeg", "art"),
        ("audio/flac", "fLaC"),
        ("audio/partial", "partial"),
        ("image/jpeg", "thumb"),
        (JSON, ""),
    ]);
    let challenge = begin(&base).unwrap();
    assert_eq!(challenge.code, "123456");
    assert!(challenge.poll().unwrap().is_none());
    let session = reopened(challenge.poll().unwrap().unwrap());
    let scope = session.cache_scope();
    assert!(session.saved_track(&scope, "a3-b7").is_some());
    assert!(session.saved_track(&scope, "xyz").is_none());
    assert!(session.saved_track(&scope, "---").is_none());
    let (tracks, more) = session.browse("7", "", &mut Cursor::default()).unwrap();
    assert!(!more);
    assert_eq!(tracks[0].artist, "Nord, Süd");
    assert_eq!(tracks[0].number, Some(3));
    assert_eq!(tracks[0].year, Some(2020));
    assert_eq!(tracks[0].genre.as_deref(), Some("Jazz, Soul"));
    assert_eq!(tracks[0].bit_depth, Some(24));
    assert_eq!(tracks[0].bitrate_kbps, Some(960));
    assert!(session.cover("../abc").is_err());
    assert_eq!(
        session.cover(tracks[0].cover_id.as_ref().unwrap()).unwrap(),
        b"art"
    );
    let transfer = Transfer::default();
    let stream = session.stream(&tracks[0].id, transfer.clone()).unwrap();
    assert_eq!(io::read_to_string(stream).unwrap(), "fLaC");
    let stream = session.stream("abc", transfer.clone()).unwrap();
    assert!(io::read_to_string(stream).is_err());
    assert!(transfer.failed());
    assert_eq!(session.thumbnail("456", 88).unwrap(), b"thumb");
    session.logout().unwrap();
    let requests = worker.join().unwrap();
    assert!(requests[0].starts_with("POST /media/QuickConnect/Initiate "));
    assert!(requests[1].starts_with("GET /media/QuickConnect/Connect?secret=example "));
    assert!(requests[3].ends_with(r#"{"Secret":"example"}"#));
    assert!(requests[4].contains("fields=Genres%2CMediaStreams"));
    assert!(requests[4].contains("parentId=7"));
    for request in &requests[4..] {
        assert!(request.contains(r#"Token="dummy""#));
        assert!(!request.lines().next().unwrap().contains("dummy"));
    }
    assert!(requests[5].starts_with("GET /media/Items/456/Images/Primary?"));
    assert!(requests[6].starts_with("GET /media/Audio/123/stream?static=true "));
    assert!(requests[8].contains("maxWidth=88&maxHeight=88"));
    assert!(requests[9].starts_with("POST /media/Sessions/Logout "));
}

const OK: &str = r#"{"subsonic-response":{"status":"ok"}}"#;

#[test]
fn navidrome_key_only_and_http_200_errors() {
    let (base, worker) = mock(vec![
        (JSON, OK),
        (
            JSON,
            r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[
                {"id":"a","title":"Test","artist":"A","displayArtist":"A feat. B","track":2,"year":2024,
                "genres":[{"name":"Pop"}],"bitDepth":16,"bitRate":820},
                {"id":"b","title":"B","artists":[{"name":"C"},{"name":"D"}],"track":0,"bitDepth":-1}]}}}"#,
        ),
        (
            JSON,
            r#"{"subsonic-response":{"status":"failed","error":{"code":40}}}"#,
        ),
        (JSON, "[]"),
    ]);
    let session = reopened(navidrome(&base, "sample+key").unwrap());
    let scope = session.cache_scope();
    assert_eq!(
        session.saved_track(&scope, "old_123").unwrap().id,
        "old_123"
    );
    assert!(
        session
            .saved_track("Navidrome-foreign", "old_123")
            .is_none()
    );
    for id in [
        "",
        "../123",
        "https://other.invalid/file",
        "a%2fb",
        "a?b",
        &"x".repeat(257),
    ] {
        assert!(session.saved_track(&scope, id).is_none());
    }
    let (tracks, more) = session.browse("7", "", &mut Cursor::default()).unwrap();
    assert!(!more);
    assert_eq!(tracks[0].title, "Test");
    assert_eq!(tracks[0].artist, "A feat. B");
    assert_eq!(tracks[0].number, Some(2));
    assert_eq!(tracks[0].year, Some(2024));
    assert_eq!(tracks[0].genre.as_deref(), Some("Pop"));
    assert_eq!(tracks[0].bit_depth, Some(16));
    assert_eq!(tracks[0].bitrate_kbps, Some(820));
    assert_eq!(tracks[1].artist, "C, D");
    assert_eq!(tracks[1].number, None);
    assert_eq!(tracks[1].bit_depth, None);
    assert!(session.stream("a", Transfer::default()).is_err());
    assert!(session.browse("7", "", &mut Cursor::default()).is_err());
    let requests = worker.join().unwrap();
    assert!(requests[1].starts_with("POST /media/rest/search3.view "));
    for request in requests {
        let (_, form) = request.split_once("\r\n\r\n").unwrap();
        assert!(form.contains("apiKey=sample%2Bkey"));
        for field in ["&u=", "&p=", "&t=", "&s="] {
            assert!(!form.contains(field));
        }
    }
}

const EXTENSIONS: &str = r#"{"subsonic-response":{"status":"ok","openSubsonicExtensions":[
    {"name":"formPost","versions":[1,2]},{"name":"apiKeyAuthentication","versions":[1]}]}}"#;

#[test]
fn opensubsonic_requires_advertised_v1_before_sign_in() {
    for (username, extension) in [
        ("alice", r#"{"name":"formPost","versions":[2]}"#),
        ("", r#"{"name":"apiKeyAuthentication","versions":[1]}"#),
        ("", r#"{"name":"formPost","versions":[1]}"#),
    ] {
        let reply = format!(
            r#"{{"subsonic-response":{{"status":"ok","openSubsonicExtensions":[{extension}]}}}}"#
        );
        let (base, worker) = mock(vec![(JSON, &reply)]);
        let error = opensubsonic(&base, username, "fixture").err().unwrap();
        assert!(error.contains("does not advertise"));
        let requests = worker.join().unwrap();
        assert_eq!(
            requests[0].lines().next().unwrap(),
            "GET /media/rest/getOpenSubsonicExtensions.view?v=1.15.0&c=FerroDeck&f=json HTTP/1.1"
        );
        assert!(!requests[0].contains("fixture"));
        assert!(!requests[0].contains("alice"));
    }
}

#[test]
fn opensubsonic_uses_form_auth_for_search_art_and_streaming() {
    let (base, worker) = mock(vec![
        (JSON, EXTENSIONS),
        (JSON, OK),
        (
            JSON,
            r#"{"subsonic-response":{"status":"ok","musicFolders":{"musicFolder":[{"id":"7","name":"Music"}]}}}"#,
        ),
        (
            JSON,
            r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"42","title":"Test","coverArt":"art"}]}}}"#,
        ),
        ("image/jpeg", "art"),
        ("audio/flac", "audio"),
        (JSON, EXTENSIONS),
        (JSON, OK),
    ]);
    let session = reopened(opensubsonic(&base, "alice", "fixture").unwrap());
    let library = &session.libraries().unwrap()[0];
    let (songs, _) = session
        .browse(&library.id, "", &mut Cursor::default())
        .unwrap();
    let song = &songs[0];
    assert_eq!(
        session
            .thumbnail(song.cover_id.as_deref().unwrap(), 88)
            .unwrap(),
        b"art"
    );
    let mut audio = Vec::new();
    session
        .stream(&song.id, Transfer::default())
        .unwrap()
        .read_to_end(&mut audio)
        .unwrap();
    assert_eq!(audio, b"audio");
    let by_key = reopened(opensubsonic(&base, "", "alice").unwrap());
    assert_ne!(session.cache_scope(), by_key.cache_scope());
    let requests = worker.join().unwrap();
    for request in &requests[1..6] {
        assert!(request.starts_with("POST /media/rest/"));
        assert!(!request.lines().next().unwrap().contains('?'));
        assert!(request.contains("&u=alice&t="));
        assert!(request.contains("&s="));
        assert!(!request.contains("fixture"));
        assert!(!request.contains("apiKey"));
    }
    assert!(requests[3].starts_with("POST /media/rest/search3.view "));
    assert!(requests[3].contains("query=&musicFolderId=7"));
    assert!(requests[4].ends_with("&id=art&size=88"));
    assert!(requests[7].starts_with("POST /media/rest/ping.view "));
    assert!(requests[7].ends_with("&apiKey=alice"));
    assert!(!requests[7].contains("&u="));
}

#[test]
fn airsonic_fresh_salt_per_request() {
    let (base, worker) = mock(vec![
        (JSON, OK),
        (
            JSON,
            r#"{"subsonic-response":{"status":"ok","indexes":{"index":[{"artist":[{"id":"12"}]}]}}}"#,
        ),
        (
            JSON,
            r#"{"subsonic-response":{"status":"ok","directory":{"child":[{"id":12,"isDir":true},{"id":42,"title":"Test","genre":"Jazz"}]}}}"#,
        ),
        (
            JSON,
            r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"42","title":"Test"}]}}}"#,
        ),
    ]);
    let session = reopened(airsonic(&base, "alice", "fixture").unwrap());
    let mut cursor = Cursor::default();
    let (root, more) = session.browse("1", "", &mut cursor).unwrap();
    assert!(more && root.is_empty());
    let (tracks, more) = session.browse("1", "", &mut cursor).unwrap();
    assert!(!more);
    assert_eq!(tracks[0].id, "42");
    assert_eq!(tracks[0].genre.as_deref(), Some("Jazz"));
    let (hits, _) = session.browse("1", "Test", &mut Cursor::default()).unwrap();
    assert_eq!(hits[0].id, tracks[0].id);
    let requests = worker.join().unwrap();
    assert!(requests[1].starts_with("POST /media/rest/getIndexes.view "));
    assert!(requests[1].contains("musicFolderId=1"));
    assert!(requests[2].starts_with("POST /media/rest/getMusicDirectory.view "));
    assert!(requests[2].ends_with("&id=12"));
    assert!(requests[3].contains("query=Test&musicFolderId=1"));
    for request in &requests {
        assert!(!request.contains("fixture"));
        assert!(request.contains("&u=alice&t="));
        assert!(!request.contains("apiKey"));
    }
    assert_ne!(
        requests[0].split_once("&s=").unwrap().1,
        requests[1]
            .split_once("&s=")
            .unwrap()
            .1
            .split('&')
            .next()
            .unwrap()
    );
}

#[test]
fn emby_uses_its_own_token_and_api_path() {
    let (base, worker) = mock(vec![
        (JSON, r#"{"AccessToken":"sample","User":{"Id":"123"}}"#),
        (
            JSON,
            r#"{"Items":[{"Id":"321","Name":"Title","ArtistItems":[{"Name":"Band"}],"GenreItems":[{"Name":"Rock"}]}]}"#,
        ),
        ("Application/Ogg; codecs=vorbis", "track"),
        (JSON, ""),
    ]);
    let session = reopened(emby(&base, "user", "fixture").unwrap());
    let (tracks, more) = session.browse("7", "", &mut Cursor::default()).unwrap();
    assert!(!more);
    assert_eq!(tracks[0].artist, "Band");
    assert_eq!(tracks[0].genre.as_deref(), Some("Rock"));
    assert_eq!(tracks[0].bitrate_kbps, None);
    let stream = session.stream(&tracks[0].id, Transfer::default()).unwrap();
    assert_eq!(io::read_to_string(stream).unwrap(), "track");
    session.logout().unwrap();
    let requests = worker.join().unwrap();
    assert!(requests[0].starts_with("POST /media/emby/Users/AuthenticateByName "));
    assert!(requests[0].contains(r#""Pw":"fixture""#));
    assert!(requests[2].starts_with("GET /media/emby/Audio/321/stream?static=true "));
    assert!(requests[3].starts_with("POST /media/emby/Sessions/Logout "));
    for request in &requests[1..] {
        assert!(request.contains("authorization: Emby "));
        assert!(request.contains("x-emby-token: sample"));
        assert!(!request.contains("fixture"));
    }
}

#[test]
fn bookshelf_refresh_and_single_file_download() {
    let (base, worker) = mock(vec![
        (
            JSON,
            r#"{"user":{"accessToken":"old","refreshToken":"one"}}"#,
        ),
        ("expired", ""),
        (
            JSON,
            r#"{"user":{"accessToken":"new","refreshToken":"two"}}"#,
        ),
        (
            JSON,
            r#"{"libraries":[{"id":"lib_p","mediaType":"podcast"},{"id":"lib_b","mediaType":"book","name":"Other"},{"id":"lib_a","mediaType":"book","name":"Archives"}]}"#,
        ),
        (
            JSON,
            r#"{"results":[{"media":{"numAudioFiles":2}},{"id":"book_a","media":{"numAudioFiles":1,"size":900000000,
                "metadata":{"authorName":"Ada","title":"Test","publishedYear":"2008","genres":["Krimi"]}}}]}"#,
        ),
        (JSON, r#"{"media":{"audioFiles":[{"ino":"123"}]}}"#),
        ("audio/mpeg", "audio"),
        (JSON, ""),
    ]);
    let session = reopened(audiobookshelf(&base, "reader", "fixture").unwrap());
    let (saved, renewed) = std::sync::mpsc::channel();
    session.on_renewed(move |data| saved.send(data).unwrap());
    let libraries = session.libraries().unwrap();
    assert_eq!(libraries.len(), 2);
    assert_eq!(libraries[1].name, "Archives");
    // The renewed sign-in replaces the revoked one.
    let session = restore(&renewed.try_recv().unwrap()).unwrap();
    let (tracks, more) = session
        .browse(&libraries[1].id, "", &mut Cursor::default())
        .unwrap();
    assert!(!more);
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].artist, "Ada");
    assert_eq!(tracks[0].year, Some(2008));
    assert_eq!(tracks[0].genre.as_deref(), Some("Krimi"));
    assert!(session.cover("../abc").is_err());
    let stream = session.stream(&tracks[0].id, Transfer::default()).unwrap();
    assert_eq!(io::read_to_string(stream).unwrap(), "audio");
    session.logout().unwrap();
    let requests = worker.join().unwrap();
    assert!(requests[0].starts_with("POST /media/login "));
    assert!(requests[0].contains("x-return-tokens: true"));
    assert!(requests[1].contains("authorization: Bearer old"));
    assert!(requests[2].starts_with("POST /media/auth/refresh "));
    assert!(requests[2].contains("x-refresh-token: one"));
    assert!(
        requests[4]
            .starts_with("GET /media/api/libraries/lib_a/items?minified=1&limit=200&page=0 ")
    );
    assert!(requests[6].starts_with("GET /media/api/items/book_a/file/123/download "));
    assert!(requests[7].starts_with("POST /media/logout "));
    assert!(requests[7].contains("x-refresh-token: two"));
    for request in &requests[3..] {
        assert!(request.contains("authorization: Bearer new"));
        assert!(!request.contains("fixture"));
    }
}

#[test]
fn an_unreachable_server_keeps_the_saved_sign_in() {
    let (base, worker) = mock(vec![
        (JSON, OK),
        ("bad-request", ""),
        (
            JSON,
            r#"{"subsonic-response":{"status":"ok","musicFolders":{"musicFolder":[{"id":"7","name":"Music"}]}}}"#,
        ),
    ]);
    let data = navidrome(&base, "key").unwrap().credential().unwrap();
    let connect = || browser::Source::reconnect("Navidrome", restore(&data).unwrap());
    assert!(connect().is_err());
    assert!(connect().is_ok());
    let requests = worker.join().unwrap();
    assert!(requests[2].starts_with("POST /media/rest/getMusicFolders.view "));
    for data in [&b""[..], b"[]", br#"["http://a","Unknown","",["",""]]"#] {
        assert!(restore(data).is_err());
    }
}

#[test]
fn stream_seeks_with_validated_ranges_and_stops_on_cancel() {
    let (base, worker) = mock(vec![
        (JSON, r#"{"AccessToken":"sample","User":{"Id":"123"}}"#),
        ("audio/full-range", "abcdef"),
        ("audio/range", "def"),
        ("audio/flac", "abcdef"),
        ("audio/range", "def"),
    ]);
    let session = emby(&base, "user", "fixture").unwrap();
    let transfer = Transfer::default();
    let mut stream = session.stream("123", transfer.clone()).unwrap();
    assert_eq!(stream.byte_len(), Some(6));
    assert!(stream.supports_ranges());
    assert!(stream.seek(SeekFrom::End(1)).is_err());
    stream.seek(SeekFrom::Start(3)).unwrap();
    assert_eq!(io::read_to_string(&mut stream).unwrap(), "def");
    stream.seek(SeekFrom::Start(1)).unwrap();
    assert_eq!(io::read_to_string(&mut stream).unwrap(), "bcdef");
    stream.seek(SeekFrom::Start(2)).unwrap();
    assert!(io::read_to_string(&mut stream).is_err());
    assert!(transfer.failed());
    transfer.cancel();
    assert!(session.stream("123", transfer).is_err());
    let requests = worker.join().unwrap();
    assert!(requests[1].contains("range: bytes=0-"));
    assert!(requests[2].contains("range: bytes=3-"));
    assert!(requests[4].contains("range: bytes=2-"));
}

#[test]
fn stream_rejects_bad_initial_ranges_and_cancels_large_files() {
    let (base, worker) = mock(vec![
        (JSON, OK),
        ("audio/range", "def"),
        ("audio/flac", ""),
        ("audio/large", "a"),
    ]);
    let session = navidrome(&base, "sample").unwrap();
    let transfer = Transfer::default();
    assert!(session.stream("a", transfer.clone()).is_err());
    assert!(session.stream("a", transfer.clone()).is_err());
    let mut stream = session.stream("a", transfer.clone()).unwrap();
    assert!(!stream.supports_ranges());
    assert_eq!(stream.byte_len(), Some(300 * 1024 * 1024));
    let mut first = [0];
    stream.read_exact(&mut first).unwrap();
    assert_eq!(first, *b"a");
    transfer.cancel();
    assert_eq!(
        stream.read(&mut first).unwrap_err().kind(),
        io::ErrorKind::ConnectionAborted
    );
    assert!(!transfer.failed());
    worker.join().unwrap();
}

#[test]
fn resume_interrupted_range_only_for_unchanged_content() {
    let (base, worker) = mock(vec![
        (JSON, OK),
        ("audio/interrupted", "abc"),
        ("audio/resumed", "def"),
        ("audio/interrupted", "abc"),
        ("audio/range", "xyz"),
    ]);
    let session = navidrome(&base, "sample").unwrap();
    let transfer = Transfer::default();
    let stream = session.stream("a", transfer.clone()).unwrap();
    assert_eq!(io::read_to_string(stream).unwrap(), "abcdef");
    assert!(!transfer.failed());
    let stream = session.stream("a", transfer.clone()).unwrap();
    assert!(io::read_to_string(stream).is_err());
    assert!(transfer.failed());
    let requests = worker.join().unwrap();
    for i in [2, 4] {
        assert!(requests[i].contains("range: bytes=3-"));
    }
}

#[test]
fn cache_scope_is_stable_and_separates_accounts_and_servers() {
    let (base, worker) = mock(vec![(JSON, OK); 3]);
    let one = navidrome(&base, "first-key").unwrap();
    let again = navidrome(&format!("{base}/"), "first-key").unwrap();
    let other = navidrome(&base, "other-key").unwrap();
    let scope = one.cache_scope();
    assert!(scope.starts_with("Navidrome-"));
    assert!(!scope.contains("first-key") && !scope.contains("127."));
    assert_eq!(scope, again.cache_scope());
    assert_ne!(scope, other.cache_scope());
    let mut moved = one.clone();
    moved.server.base.set_path("/new/");
    assert_ne!(scope, moved.cache_scope());
    worker.join().unwrap();
}

#[test]
fn jellyfin_discovers_audio_views_and_searches_past_the_first_page() {
    let rows: Vec<_> = (1..=200)
        .map(|id| json!({"Id":id.to_string(),"Name":format!("Song {id}")}))
        .collect();
    let page = json!({"TotalRecordCount":201,"Items":rows}).to_string();
    let hit = r#"{"Items":[{"Id":"201","Name":"Über & Мир"}],"TotalRecordCount":201}"#;
    let (base, worker) = mock(vec![
        (JSON, r#"{"Code":"123456","Secret":"example"}"#),
        (JSON, r#"{"Authenticated":true}"#),
        (JSON, r#"{"AccessToken":"dummy","User":{"Id":"abc"}}"#),
        (
            JSON,
            r#"{"Items":[{"Id":"1","CollectionType":"movies"},{"Id":"2","Name":"Jazz","CollectionType":"music"},{"Id":"3","Name":"Klassik","CollectionType":"Music"}]}"#,
        ),
        (JSON, &page),
        (JSON, &page),
        (JSON, hit),
        (
            JSON,
            r#"{"Items":[{"Id":"201","Name":"Über & Мир"}],"TotalRecordCount":1}"#,
        ),
    ]);
    let session = begin(&base).unwrap().poll().unwrap().unwrap();
    let libraries = session.libraries().unwrap();
    assert_eq!(libraries.len(), 2);
    assert_eq!(libraries[1].name, "Klassik");
    let mut cursor = Cursor::default();
    assert!(session.browse("../escape", "", &mut cursor).is_err());
    let id = &libraries[1].id;
    let (first, more) = session.browse(id, "", &mut cursor).unwrap();
    assert!(more);
    assert_eq!(first.len(), 200);
    assert!(session.browse(id, "", &mut cursor).is_err());
    let (second, more) = session.browse(id, "", &mut cursor).unwrap();
    assert!(!more);
    assert_eq!(second[0].id, "201");
    let (matches, more) = session
        .browse(id, " Über & Мир ", &mut Cursor::default())
        .unwrap();
    assert!(!more);
    assert_eq!(matches[0].id, second[0].id);
    let requests = worker.join().unwrap();
    assert!(requests[3].starts_with("GET /media/UserViews?userId=abc "));
    assert!(requests[4].contains("parentId=3"));
    assert!(requests[4].contains("startIndex=0"));
    assert!(requests[5].contains("startIndex=200"));
    assert!(requests[6].contains("startIndex=200"));
    assert!(requests[7].contains("startIndex=0"));
    assert!(requests[7].contains("searchTerm=%C3%9Cber+%26+%D0%9C%D0%B8%D1%80"));
}

#[test]
fn media_search_expands_albums_and_artists_once_per_track() {
    let (base, worker) = mock(vec![
        (JSON, r#"{"Code":"123456","Secret":"example"}"#),
        (JSON, r#"{"Authenticated":true}"#),
        (JSON, r#"{"AccessToken":"dummy","User":{"Id":"abc"}}"#),
        (
            JSON,
            r#"{"TotalRecordCount":4,"Items":[{"Id":"1","Type":"Audio","Name":"Sun"},{"Id":"a","Type":"MusicAlbum"},{"Id":"b","Type":"MusicAlbum"},{"Id":"c","Type":"MusicArtist"}]}"#,
        ),
        (
            JSON,
            r#"{"TotalRecordCount":2,"Items":[{"Id":"1","Name":"Sun"},{"Id":"2","Name":"Day"}]}"#,
        ),
        (
            JSON,
            r#"{"TotalRecordCount":3,"Items":[{"Id":"1","Name":"Sun"},{"Id":"2","Name":"Day"}]}"#,
        ),
        (
            JSON,
            r#"{"TotalRecordCount":3,"Items":[{"Id":"3","Name":"Moon"}]}"#,
        ),
    ]);
    let session = begin(&base).unwrap().poll().unwrap().unwrap();
    let mut cursor = Cursor::default();
    let mut all = Vec::new();
    loop {
        let (tracks, more) = session.browse("7", "Sun", &mut cursor).unwrap();
        all.extend(tracks.into_iter().map(|t| t.title));
        if !more {
            break;
        }
    }
    assert_eq!(all, ["Sun", "Day", "Moon"]);
    let requests = worker.join().unwrap();
    assert!(requests[3].contains("includeItemTypes=Audio%2CMusicAlbum%2CMusicArtist"));
    assert!(requests[4].contains("parentId=7&albumIds=a%2Cb"));
    assert!(!requests[4].contains("searchTerm"));
    assert!(requests[5].contains("parentId=7&artistIds=c"));
    assert!(requests[6].contains("startIndex=2"));
}

#[test]
fn emby_views_preserve_user_and_restrict_search_to_the_selected_parent() {
    let (base, worker) = mock(vec![
        (JSON, r#"{"AccessToken":"sample","User":{"Id":"abc"}}"#),
        (
            JSON,
            r#"{"Items":[{"Id":"123","Name":"Classics","CollectionType":"music"}]}"#,
        ),
        (JSON, r#"{"Items":[],"TotalRecordCount":0}"#),
        (JSON, r#"{"Items":[{"Id":"321","Type":"MusicAlbum"}]}"#),
        (
            JSON,
            r#"{"Items":[{"Id":"345","Type":"Audio","Name":"Rain"}]}"#,
        ),
    ]);
    let session = emby(&base, "user", "fixture").unwrap();
    let libraries = session.libraries().unwrap();
    let (hits, more) = session
        .browse(&libraries[0].id, "missing", &mut Cursor::default())
        .unwrap();
    assert!(hits.is_empty() && !more);
    let mut cursor = Cursor::default();
    let (hits, more) = session.browse("123", "Water", &mut cursor).unwrap();
    assert!(hits.is_empty() && more);
    let (hits, more) = session.browse("123", "Water", &mut cursor).unwrap();
    assert!(!more);
    assert_eq!(hits[0].title, "Rain");
    let requests = worker.join().unwrap();
    assert!(requests[1].starts_with("GET /media/emby/Users/abc/Views?"));
    assert!(requests[2].contains("parentId=123"));
    assert!(requests[2].contains("searchTerm=missing"));
    assert!(requests[4].contains("parentId=321"));
    assert!(!requests[4].contains("parentId=123"));
}

#[test]
fn subsonic_folders_and_paged_search() {
    let songs: Vec<_> = (1..=200)
        .map(|id| json!({"id":id,"title":"Test"}))
        .collect();
    let page =
        json!({"subsonic-response":{"status":"ok","searchResult3":{"song":songs}}}).to_string();
    let (base, worker) = mock(vec![
        (JSON, OK),
        (
            JSON,
            r#"{"subsonic-response":{"status":"ok","musicFolders":{"musicFolder":[{"id":"1","name":"Singles"},{"id":3,"name":"Albums"}]}}}"#,
        ),
        (JSON, &page),
        (
            JSON,
            r#"{"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":201,"title":"Test"}]}}}"#,
        ),
    ]);
    let session = navidrome(&base, "example").unwrap();
    let libraries = session.libraries().unwrap();
    assert_eq!(libraries[1].name, "Albums");
    let mut cursor = Cursor::default();
    let (first, more) = session
        .browse(&libraries[1].id, "Test", &mut cursor)
        .unwrap();
    assert!(more && first.len() == 200);
    let (next, more) = session
        .browse(&libraries[1].id, "Test", &mut cursor)
        .unwrap();
    assert!(!more);
    assert_eq!(next[0].id, "201");
    let requests = worker.join().unwrap();
    assert!(requests[1].starts_with("POST /media/rest/getMusicFolders.view "));
    assert!(requests[2].contains("query=Test&musicFolderId=3"));
    assert!(requests[2].contains("songOffset=0"));
    assert!(requests[3].contains("songOffset=200"));
}

#[test]
fn bookshelf_search_scans_past_unplayable_and_unrelated_books() {
    let (base, worker) = mock(vec![
        (
            JSON,
            r#"{"user":{"accessToken":"one","refreshToken":"two"}}"#,
        ),
        (
            JSON,
            r#"{"total":3,"results":[{"id":"book_a","media":{"numAudioFiles":2}},{"id":"book_b","media":{"numAudioFiles":1,"metadata":{"title":"Other"}}}]}"#,
        ),
        (
            JSON,
            r#"{"total":3,"results":[{"id":"book_c","media":{"numAudioFiles":1,"metadata":{"title":"Test","authorName":"Зоя"}}}]}"#,
        ),
    ]);
    let session = audiobookshelf(&base, "reader", "fixture").unwrap();
    let mut cursor = Cursor::default();
    let (first, more) = session.browse("a", "зоя", &mut cursor).unwrap();
    assert!(first.is_empty() && more);
    let (second, more) = session.browse("a", "зоя", &mut cursor).unwrap();
    assert!(!more);
    assert_eq!(second[0].id, "book_c");
    let requests = worker.join().unwrap();
    assert!(requests[1].contains("&page=0 "));
    assert!(requests[2].contains("&page=1 "));
}
