//! Read a single user-selected WebDAV tree, one directory per browser job.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as ID};
use percent_encoding::percent_decode_str;
use roxmltree::Document;
use std::collections::BTreeSet;

pub fn webdav(address: &str, user: &str, password: &str) -> Result<Session, String> {
    if user.trim().is_empty() || user.contains(':') || user.chars().any(char::is_control) {
        return Err("Username required.".into());
    }
    Ok(Session {
        server: Server::new(address)?,
        login: Arc::new(Login::WebDav {
            user: user.into(),
            password: password.to_owned().into(),
        }),
    })
}

fn segment(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\', '%'])
        && !name.chars().any(char::is_control)
}

/// File extensions of formats the audio engine decodes.
pub const AUDIO: &[&str] = &[
    "flac", "mp3", "ogg", "oga", "opus", "wav", "aif", "aiff", "caf", "m4a", "m4b", "mp4", "aac",
    "mka", "mp2",
];

fn audio(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| AUDIO.iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

pub(super) fn audio_path(id: &str) -> Result<String, String> {
    if id.len() > 1024 {
        return Err(INVALID.into());
    }
    let path = String::from_utf8(ID.decode(id).map_err(|_| INVALID)?).map_err(|_| INVALID)?;
    if !path.split('/').all(segment) || !audio(&path) {
        return Err(INVALID.into());
    }
    Ok(path)
}

fn resource(server: &Server, path: &str) -> Result<Url, String> {
    let mut url = server.base.clone();
    if !path.is_empty() {
        url.path_segments_mut()
            .map_err(|_| INVALID)?
            .pop_if_empty()
            .extend(path.split('/'));
    }
    Ok(url)
}

/// An LRC file with the same name next to the track.
pub(super) fn lyrics_url(server: &Server, id: &str) -> Result<Url, String> {
    let path = audio_path(id)?;
    let stem = path.rsplit_once('.').ok_or(INVALID)?.0;
    resource(server, &format!("{stem}.lrc"))
}

pub(super) fn file_url(server: &Server, id: &str) -> Result<Url, String> {
    resource(server, &audio_path(id)?)
}

fn children(url: &Url, body: &[u8]) -> Result<BTreeSet<(String, bool)>, String> {
    let doc = Document::parse_with_options(
        std::str::from_utf8(body).map_err(|_| INVALID)?,
        roxmltree::ParsingOptions {
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .map_err(|_| INVALID)?;
    let root = doc.root_element();
    let dav = |tag: &'static str| ("DAV:", tag);
    if !root.has_tag_name(dav("multistatus")) {
        return Err(INVALID.into());
    }
    // Servers may escape characters that our own URLs leave as they are.
    let decode = |path: &str| {
        percent_decode_str(path)
            .decode_utf8()
            .ok()
            .map(|s| s.into_owned())
    };
    let parent = decode(url.path()).ok_or(INVALID)?;
    let mut entries = BTreeSet::new();
    for row in root.children().filter(|n| n.has_tag_name(dav("response"))) {
        let Some(kind) = row
            .children()
            .filter(|n| n.has_tag_name(dav("propstat")))
            .find_map(|prop| {
                let code = prop
                    .children()
                    .find(|n| n.has_tag_name(dav("status")))?
                    .text()?
                    .split_whitespace()
                    .nth(1)?;
                if code != "200" {
                    return None;
                }
                prop.children()
                    .find(|n| n.has_tag_name(dav("prop")))?
                    .children()
                    .find(|n| n.has_tag_name(dav("resourcetype")))
            })
        else {
            continue;
        };
        let href = row
            .children()
            .find(|n| n.has_tag_name(dav("href")))
            .and_then(|n| n.text())
            .ok_or(INVALID)?;
        let Ok(child) = url.join(href) else {
            continue;
        };
        if child.origin() != url.origin()
            || child.query().is_some()
            || child.fragment().is_some()
            || !child.username().is_empty()
            || child.password().is_some()
        {
            continue;
        }
        let Some(path) = decode(child.path()) else {
            continue;
        };
        let Some(name) = path.strip_prefix(&parent) else {
            continue;
        };
        let name = name.strip_suffix('/').unwrap_or(name);
        let folder = kind.children().any(|n| n.has_tag_name(dav("collection")));
        if segment(name) && (folder || audio(name)) {
            entries.insert((name.to_owned(), folder));
        }
    }
    Ok(entries)
}

impl Session {
    fn dav_directory(&self, path: &str) -> Result<BTreeSet<(String, bool)>, String> {
        let Login::WebDav { user, password } = &*self.login else {
            return Err(INVALID.into());
        };
        let url = resource(&self.server, path)?;
        let response = perform(
            self.server
                .client
                .request(
                    reqwest::Method::from_bytes(b"PROPFIND").unwrap(),
                    url.clone(),
                )
                .basic_auth(user, Some(password.as_str()))
                .header("Depth", "1")
                .header(CONTENT_TYPE, "application/xml; charset=utf-8")
                .body(r#"<propfind xmlns="DAV:"><prop><resourcetype/></prop></propfind>"#),
        )?;
        if response.status() != 207 {
            checked(response)?;
            return Err(INVALID.into());
        }
        children(&url, &bytes(response)?)
    }

    pub(super) fn dav_libraries(&self) -> Result<Vec<Library>, String> {
        self.dav_directory("")?;
        let name = self
            .server
            .base
            .path()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("");
        Ok(vec![Library {
            id: "root".into(),
            name: if name.is_empty() {
                "WebDAV".into()
            } else {
                percent_decode_str(name).decode_utf8_lossy().into_owned()
            },
            is_music: false,
        }])
    }

    pub(super) fn dav_page(
        &self,
        id: &str,
        query: &str,
        cursor: &mut Cursor,
    ) -> Result<(Vec<Track>, bool), String> {
        if id != "root" {
            return Err(INVALID.into());
        }
        let path = cursor.directories.last().cloned().unwrap_or_default();
        let children = self.dav_directory(&path)?;
        let query = query.to_lowercase();
        let mut tracks = Vec::new();
        let mut folders = Vec::new();
        for (name, folder) in children {
            let relative = format!("{path}{name}");
            if relative.len() > 768 {
                continue;
            }
            if folder {
                folders.push(relative + "/");
            } else if query.is_empty() || relative.to_lowercase().contains(&query) {
                tracks.push(Track {
                    id: ID.encode(&relative),
                    title: name.rsplit_once('.').unwrap().0.to_owned(),
                    album: path
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .into(),
                    ..Default::default()
                });
            }
        }
        if cursor.directories.len() + folders.len() > 10_000 {
            return Err("Server response too large.".into());
        }
        cursor.directories.pop();
        cursor.directories.extend(folders.into_iter().rev());
        Ok((tracks, !cursor.directories.is_empty()))
    }
}

#[test]
fn webdav_stays_under_the_selected_root_and_reopens_a_saved_track() {
    let listing = |rows: &[(&str, bool)]| {
        let mut body = String::from(r#"<multistatus xmlns="DAV:">"#);
        for (href, folder) in rows {
            let kind = if *folder { "<collection/>" } else { "" };
            body += &format!(
                "<response><href>{href}</href><propstat><prop><resourcetype>{kind}</resourcetype></prop><status>HTTP/1.1 200 OK</status></propstat></response>"
            );
        }
        body + "</multistatus>"
    };
    let root = listing(&[
        ("/media/", true),
        ("/media/Mix%20One/", true),
        ("https://other.invalid/media/evil.mp3", false),
        ("/media/bad%2Fname.mp3", false),
        ("/media/.%2e/bad.mp3", false),
        ("/media/a.mp3?token=x", false),
    ]);
    let mix = listing(&[
        ("/media/Mix%20One/T%C3%B6n.flac", false),
        ("cover.jpg", false),
    ]);
    let (base, worker) = tests::mock(vec![
        ("application/xml", &root),
        ("application/xml", &root),
        ("application/xml", &mix),
        ("audio/flac", "fLaC"),
    ]);
    let s = crate::tests::reopened(webdav(&base, "user", "pass").unwrap());
    let library = &s.libraries().unwrap()[0];
    let mut cursor = Cursor::default();
    let (tracks, more) = s.browse(&library.id, "tön", &mut cursor).unwrap();
    assert!(tracks.is_empty() && more);
    let (tracks, more) = s.browse(&library.id, "tön", &mut cursor).unwrap();
    assert_eq!(tracks.len(), 1);
    assert!(!more);
    assert_eq!(tracks[0].title, "Tön");
    let id = &tracks[0].id;
    let scope = s.cache_scope();
    assert!(s.saved_track(&scope, id).is_some());
    for path in [
        "../bad.mp3",
        "/abs.mp3",
        "x/../../a.mp3",
        "%2f.mp3",
        "info.xml",
    ] {
        assert!(s.saved_track(&scope, &ID.encode(path)).is_none());
    }
    assert_eq!(bytes(s.media(id, None, 0).unwrap()).unwrap(), b"fLaC");
    let reqs = worker.join().unwrap();
    assert!(reqs[2].starts_with("PROPFIND /media/Mix%20One/ "));
    assert!(reqs[2].to_lowercase().contains("depth: 1"));
    assert!(reqs[3].starts_with("GET /media/Mix%20One/T%C3%B6n.flac "));
}

#[test]
fn listings_match_names_the_server_escapes_differently() {
    let server = Server::new("https://dav.example/Music").unwrap();
    for (folder, href) in [
        ("Rock & Roll/", "/Music/Rock%20%26%20Roll/"),
        ("Live [2001]/", "/Music/Live%20%5B2001%5D/"),
        ("Björk/", "/Music/Bj%c3%b6rk/"),
    ] {
        let row = |name: &str| {
            format!(
                "<response><href>{href}{name}</href><propstat><prop><resourcetype/></prop><status>HTTP/1.1 200 OK</status></propstat></response>"
            )
        };
        let body = format!(
            r#"<multistatus xmlns="DAV:">{}{}{}</multistatus>"#,
            row("a%26b.flac"),
            row("%ff.flac"),
            row("x%2Fy.flac")
        );
        let url = resource(&server, folder).unwrap();
        let entries = children(&url, body.as_bytes()).unwrap();
        assert_eq!(entries, BTreeSet::from([("a&b.flac".to_owned(), false)]));
    }
}
