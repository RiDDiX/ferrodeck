use super::{MAX_TRACKS, Playlist, Track, invalid};
use std::{fmt::Write, io};
use url::form_urlencoded;

const REMOTE: &str = "ferrodeck://track?";

pub fn write(list: &Playlist) -> String {
    let mut data = format!("#EXTM3U\n#PLAYLIST:{}\n", list.name);
    for track in &list.tracks {
        let duration = track.duration.map_or(-1, i64::from);
        let artist = &track.artist;
        let separator = if artist.is_empty() { "" } else { " - " };
        writeln!(
            data,
            "#EXTINF:{duration},{artist}{separator}{}",
            track.title
        )
        .unwrap();
        if !track.album.is_empty() {
            writeln!(data, "#EXTALB:{}", track.album).unwrap();
        }
        if !artist.is_empty() || track.title.contains(" - ") {
            writeln!(data, "#EXTART:{artist}").unwrap();
        }
        if track.path.is_empty() {
            let query = form_urlencoded::Serializer::new(String::new())
                .append_pair("provider", &track.provider)
                .append_pair("id", &track.id)
                .finish();
            writeln!(data, "{REMOTE}{query}").unwrap();
        } else {
            if track.path.starts_with('#') {
                data.push_str("./");
            }
            writeln!(data, "{}", track.path).unwrap();
        }
    }
    data
}

pub fn read(data: &str, name: &str) -> io::Result<Playlist> {
    let mut name = name.trim();
    let mut tracks = Vec::new();
    let mut current = Track::default();
    let mut artist = None;
    let mut caption = None;
    for raw in data.lines() {
        let line = raw.trim();
        if let Some(value) = line.strip_prefix("#PLAYLIST:") {
            name = value.trim();
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            let (duration, title) = value
                .split_once(',')
                .ok_or_else(|| invalid("Invalid EXTINF line."))?;
            caption = Some(title);
            current.duration = duration
                .trim()
                .split('.')
                .next()
                .and_then(|s| s.parse().ok());
        } else if let Some(value) = line.strip_prefix("#EXTALB:") {
            current.album = value.into();
        } else if let Some(value) = line.strip_prefix("#EXTART:") {
            artist = Some(value);
        } else if !line.is_empty() && !line.starts_with('#') {
            if tracks.len() == MAX_TRACKS {
                return Err(invalid("Too many playlist entries."));
            }
            let text = caption.take().unwrap_or_default();
            let (artist_name, title) = match artist.take() {
                Some("") => ("", text),
                Some(name) => (
                    name,
                    text.strip_prefix(name)
                        .and_then(|s| s.strip_prefix(" - "))
                        .unwrap_or(text),
                ),
                None => text.split_once(" - ").unwrap_or(("", text)),
            };
            current.artist = artist_name.into();
            current.title = title.into();
            if let Some(query) = line.strip_prefix(REMOTE) {
                for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                    match key.as_ref() {
                        "provider" => current.provider = value.into_owned(),
                        "id" => current.id = value.into_owned(),
                        _ => return Err(invalid("Invalid server reference.")),
                    }
                }
            } else {
                current.path = line.into();
            }
            tracks.push(std::mem::take(&mut current));
        }
    }
    if caption.is_some() || (tracks.is_empty() && !data.starts_with("#EXTM3U")) {
        return Err(invalid("Incomplete M3U8 playlist."));
    }
    Ok(Playlist {
        name: name.into(),
        tracks,
    })
}
