//! Tags of local files. lofty reads most of them, the rest is parsed here within fixed limits.
use std::{
    fs::File,
    io::{Cursor, Read, Seek, SeekFrom},
    path::Path,
};

use ferrodeck_audio::cue;
use ferrodeck_core::Lyrics;
use ferrodeck_providers::Gain;
use lofty::{
    config::ParseOptions,
    file::{AudioFile, FileType, TaggedFile, TaggedFileExt},
    probe::Probe,
    tag::{Accessor, ItemKey},
};

const TEXT_LIMIT: u64 = 1 << 20;
const PICTURE_LIMIT: u64 = 16 << 20;

#[derive(Debug, Default, PartialEq)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub disc: Option<u32>,
    pub number: Option<u32>,
    pub year: Option<String>,
    pub genre: Option<String>,
    pub picture: Option<Vec<u8>>,
    pub codec: String,
    pub bit_depth: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub seconds: Option<f64>,
    pub gain: Gain,
    pub lyrics: Option<String>,
}

fn decibels(value: &str) -> Option<f32> {
    let end = value.find(|c: char| !matches!(c, '0'..='9' | '+' | '-' | '.'));
    let number: f32 = value[..end.unwrap_or(value.len())].parse().ok()?;
    number.is_finite().then_some(number)
}

impl Tags {
    /// The first value of a field wins.
    fn set(&mut self, name: &str, value: &str) {
        let value = value.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        if value.is_empty() {
            return;
        }
        let field = match name.to_ascii_lowercase().as_str() {
            "title" => &mut self.title,
            "artist" => &mut self.artist,
            "album" => &mut self.album,
            "album_artist" | "albumartist" | "album artist" => &mut self.album_artist,
            "genre" => &mut self.genre,
            "date" | "year" | "date_released" | "date_recorded" | "recorded date" => {
                let year = value
                    .get(..4)
                    .filter(|y| y.bytes().all(|b| b.is_ascii_digit()));
                if self.year.is_none() {
                    self.year = year.map(Into::into);
                }
                return;
            }
            "track" | "tracknumber" | "track number" | "part_number" => {
                let number = value.split('/').next().and_then(|n| n.trim().parse().ok());
                self.number = self.number.or(number.filter(|&n| n > 0));
                return;
            }
            "disc" | "discnumber" | "disc number" => {
                let number = value.split('/').next().and_then(|n| n.trim().parse().ok());
                self.disc = self.disc.or(number.filter(|&n| n > 0));
                return;
            }
            "lyrics" | "unsyncedlyrics" => &mut self.lyrics,
            name => {
                let field = match name {
                    "replaygain_track_gain" => &mut self.gain.track,
                    "replaygain_track_peak" => &mut self.gain.track_peak,
                    "replaygain_album_gain" => &mut self.gain.album,
                    "replaygain_album_peak" => &mut self.gain.album_peak,
                    _ => return,
                };
                *field = field.or(decibels(value));
                return;
            }
        };
        field.get_or_insert_with(|| value.into());
    }
}

fn load(file: &mut impl Read, size: u64, limit: u64) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    file.take(size.min(limit)).read_to_end(&mut data).ok()?;
    (data.len() as u64 == size).then_some(data)
}

/// An EBML number. All value bits set means an unknown size.
fn number(file: &mut impl Read, marker: bool) -> Option<u64> {
    let mut byte = [0];
    file.read_exact(&mut byte).ok()?;
    let length = byte[0].leading_zeros();
    if length > 7 {
        return None;
    }
    let mut value = u64::from(byte[0]);
    if !marker {
        value &= (1 << (7 - length)) - 1;
    }
    let mut full = !marker && value == (1 << (7 - length)) - 1;
    for _ in 0..length {
        file.read_exact(&mut byte).ok()?;
        full &= byte[0] == 0xff;
        value = value << 8 | u64::from(byte[0]);
    }
    Some(if full { u64::MAX } else { value })
}

fn element(file: &mut impl Read) -> Option<(u64, u64)> {
    Some((number(file, true)?, number(file, false)?))
}

fn children(mut data: &[u8]) -> impl Iterator<Item = (u64, &[u8])> {
    std::iter::from_fn(move || {
        let (id, size) = element(&mut data)?;
        let (body, rest) = data.split_at_checked(usize::try_from(size).ok()?)?;
        data = rest;
        Some((id, body))
    })
}

fn child(data: &[u8], id: u64) -> Option<&[u8]> {
    children(data).find(|c| c.0 == id).map(|c| c.1)
}

fn uint(data: &[u8]) -> u64 {
    data.iter().take(8).fold(0, |n, &b| n << 8 | u64::from(b))
}

fn float(data: &[u8]) -> Option<f64> {
    match data.len() {
        4 => Some(f32::from_be_bytes(data.try_into().ok()?).into()),
        8 => Some(f64::from_be_bytes(data.try_into().ok()?)),
        _ => None,
    }
}

const SEGMENT: u64 = 0x1853_8067;
const SEEK_HEAD: u64 = 0x114D_9B74;
const INFO: u64 = 0x1549_A966;
const TRACKS: u64 = 0x1654_AE6B;
const TAGS: u64 = 0x1254_C367;
const ATTACHMENTS: u64 = 0x1941_A469;
const CLUSTER: u64 = 0x1F43_B675;

fn keep(parts: &mut Vec<(u64, Vec<u8>)>, file: &mut impl Read, id: u64, size: u64, pictures: bool) {
    let limit = match id {
        INFO | TRACKS | TAGS => TEXT_LIMIT,
        ATTACHMENTS if pictures => PICTURE_LIMIT,
        _ => return,
    };
    if parts.iter().all(|p| p.0 != id)
        && let Some(data) = load(file, size, limit)
    {
        parts.push((id, data));
    }
}

fn matroska(file: &mut (impl Read + Seek), pictures: bool) -> Option<Tags> {
    let (_, size) = element(file)?;
    file.seek_relative(size.try_into().ok()?).ok()?;
    let (id, _) = element(file)?;
    if id != SEGMENT {
        return None;
    }
    let start = file.stream_position().ok()?;
    let mut parts: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut listed = Vec::new();
    // Everything before the audio, then whatever the index lists behind it.
    let mut audio = start;
    for _ in 0..64 {
        let Some((id, size)) = element(file) else {
            break;
        };
        if id == CLUSTER || size == u64::MAX {
            break;
        }
        audio = file.stream_position().ok()?.checked_add(size)?;
        if id == SEEK_HEAD {
            let index = load(file, size, TEXT_LIMIT)?;
            listed.extend(children(&index).filter_map(|(_, seek)| {
                let place = uint(child(seek, 0x53AC)?);
                Some((uint(child(seek, 0x53AB)?), start.checked_add(place)?))
            }));
        } else {
            keep(&mut parts, file, id, size, pictures);
        }
        file.seek(SeekFrom::Start(audio)).ok()?;
    }
    for (id, place) in listed.into_iter().take(32).filter(|e| e.1 >= audio) {
        file.seek(SeekFrom::Start(place)).ok()?;
        if let Some((_, size)) = element(file).filter(|e| e.0 == id) {
            keep(&mut parts, file, id, size, pictures);
        }
    }
    let part = |id| {
        let found = parts.iter().find(|p| p.0 == id);
        found.map_or(&[][..], |p| p.1.as_slice())
    };

    let mut song = Tags::default();
    let mut record = Tags::default();
    for (_, tag) in children(part(TAGS)).filter(|c| c.0 == 0x7373) {
        let target = child(tag, 0x63C0).unwrap_or_default();
        // Chapters and attachments have tags of their own.
        if [0x63C4, 0x63C6]
            .iter()
            .any(|&id| child(target, id).is_some_and(|v| uint(v) > 0))
        {
            continue;
        }
        let single =
            child(target, 0x68CA).map_or(child(target, 0x63C5).is_some(), |v| uint(v) < 50);
        let level = if single { &mut song } else { &mut record };
        for (_, entry) in children(tag).filter(|c| c.0 == 0x67C8) {
            if let (Some(name), Some(value)) = (child(entry, 0x45A3), child(entry, 0x4487)) {
                level.set(
                    &String::from_utf8_lossy(name),
                    &String::from_utf8_lossy(value),
                );
            }
        }
    }
    let info = part(INFO);
    if let Some(title) = child(info, 0x7BA9) {
        song.set("title", &String::from_utf8_lossy(title));
    }
    let collection = record.title;
    song.album = song.album.or(record.album).or_else(|| {
        // Above the track level, TITLE names the album.
        collection.clone().filter(|_| song.title.is_some())
    });
    song.title = song.title.or(collection);
    song.artist = song.artist.or(record.artist);
    song.genre = song.genre.or(record.genre);
    song.year = song.year.or(record.year);
    song.number = song.number.or(record.number);
    // The gain of a whole record sits above the track level.
    song.gain.album = song.gain.album.or(record.gain.album).or(record.gain.track);
    song.gain.album_peak = (song.gain.album_peak)
        .or(record.gain.album_peak)
        .or(record.gain.track_peak);

    let scale = child(info, 0x2AD7B1).map_or(1_000_000, uint) as f64;
    song.seconds = child(info, 0x4489).and_then(float).map(|d| d * scale / 1e9);
    let track = children(part(TRACKS))
        .map(|c| c.1)
        .find(|t| child(t, 0x83).is_some_and(|kind| uint(kind) == 2));
    if let Some(track) = track {
        let codec = String::from_utf8_lossy(child(track, 0x86).unwrap_or_default());
        song.codec = match &*codec {
            "A_MPEG/L3" => "MP3",
            "A_MPEG/L2" => "MP2",
            other => other
                .trim_start_matches("A_")
                .split('/')
                .next()
                .unwrap_or_default(),
        }
        .into();
        let audio = child(track, 0xE1).unwrap_or_default();
        song.sample_rate = child(audio, 0xB5).and_then(float).map(|hz| hz as u32);
        song.bit_depth = child(audio, 0x6264).map(|v| uint(v) as u32);
    }
    let mut images: Vec<_> = children(part(ATTACHMENTS))
        .map(|c| c.1)
        .filter(|f| child(f, 0x4660).is_some_and(|mime| mime.starts_with(b"image/")))
        .collect();
    images.sort_by_key(|f| !child(f, 0x466E).is_some_and(|name| name.starts_with(b"cover")));
    song.picture = images
        .first()
        .and_then(|f| child(f, 0x465C))
        .map(Into::into);
    Some(song)
}

fn caf(file: &mut (impl Read + Seek)) -> Option<Tags> {
    let mut tags = Tags {
        codec: "CAF".into(),
        ..Default::default()
    };
    let mut frame = (0, 0);
    file.seek(SeekFrom::Start(8)).ok()?;
    for _ in 0..64 {
        let mut head = [0; 12];
        if file.read_exact(&mut head).is_err() {
            break;
        }
        // Only the last chunk may have an unknown size of -1.
        let Ok(size) = u64::try_from(i64::from_be_bytes(head[4..].try_into().ok()?)) else {
            break;
        };
        let next = file.stream_position().ok()?.checked_add(size)?;
        match &head[..4] {
            b"desc" => {
                let desc = load(file, size, 64).filter(|d| d.len() >= 32)?;
                let word = |i: usize| uint(&desc[i..i + 4]) as u32;
                tags.sample_rate = float(&desc[..8]).map(|hz| hz as u32);
                tags.bit_depth = Some(word(28)).filter(|&bits| bits > 0);
                frame = (word(16), word(20));
            }
            b"info" => {
                let info = load(file, size, TEXT_LIMIT)?;
                let text = String::from_utf8_lossy(info.get(4..)?).into_owned();
                let mut fields = text.split('\0');
                while let (Some(name), Some(value)) = (fields.next(), fields.next()) {
                    tags.set(name, value);
                }
            }
            b"data" if frame.0 > 0 => {
                let rate = tags.sample_rate.filter(|&hz| hz > 0);
                tags.seconds = rate.map(|hz| {
                    size.saturating_sub(4) as f64 / f64::from(frame.0) * f64::from(frame.1)
                        / f64::from(hz)
                });
            }
            _ => {}
        }
        file.seek(SeekFrom::Start(next)).ok()?;
    }
    Some(tags)
}

/// The Ogg packets in front of the audio are ordinary FLAC metadata blocks.
fn flac_header(file: &mut impl Read) -> Option<Cursor<Vec<u8>>> {
    let mut flac = Vec::new();
    let mut packet = Vec::new();
    let mut size = 0;
    loop {
        let mut head = [0; 27];
        file.read_exact(&mut head).ok()?;
        let table = load(file, head[26].into(), 255)?;
        if &head[..4] != b"OggS" {
            return None;
        }
        for &length in &table {
            size += u64::from(length);
            if size > PICTURE_LIMIT {
                return None;
            }
            packet.extend(load(file, length.into(), 255)?);
            if length == 255 {
                continue;
            }
            let block = if flac.is_empty() {
                packet.strip_prefix(b"\x7fFLAC")?.get(4..)?
            } else {
                packet.as_slice()
            };
            let kind = *block.get(if flac.is_empty() { 4 } else { 0 })?;
            flac.extend_from_slice(block);
            packet.clear();
            if kind & 0x80 != 0 {
                return Some(Cursor::new(flac));
            }
        }
    }
}

fn standard(file: TaggedFile) -> Tags {
    let props = file.properties();
    let mut tags = Tags {
        codec: match file.file_type() {
            FileType::Mpeg => "MP3".into(),
            FileType::Mp4 => "M4A".into(),
            other => format!("{other:?}").to_uppercase(),
        },
        bit_depth: props.bit_depth().map(u32::from),
        sample_rate: props.sample_rate(),
        bitrate_kbps: props.audio_bitrate().filter(|&rate| rate > 0),
        seconds: Some(props.duration().as_secs_f64()).filter(|&s| s > 0.),
        ..Default::default()
    };
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        tags.title = tag.title().map(Into::into);
        tags.artist = tag.artist().map(Into::into);
        tags.album = tag.album().map(Into::into);
        tags.genre = tag.genre().map(Into::into);
        tags.number = tag.track();
        tags.disc = tag.disk();
        tags.year = tag.date().map(|t| t.year.to_string());
        tags.picture = tag.pictures().first().map(|p| p.data().to_vec());
        for (key, name) in [
            (ItemKey::ReplayGainTrackGain, "replaygain_track_gain"),
            (ItemKey::ReplayGainTrackPeak, "replaygain_track_peak"),
            (ItemKey::ReplayGainAlbumGain, "replaygain_album_gain"),
            (ItemKey::ReplayGainAlbumPeak, "replaygain_album_peak"),
            (ItemKey::AlbumArtist, "album_artist"),
            (ItemKey::Lyrics, "lyrics"),
            (ItemKey::UnsyncLyrics, "lyrics"),
        ] {
            if let Some(value) = tag.get_string(key) {
                tags.set(name, value);
            }
        }
        // Opus counts in 1/256 dB towards a level 5 dB below ReplayGain.
        let r128 = |key| Some(decibels(tag.get_string(key)?)? / 256. + 5.);
        tags.gain.track = tags.gain.track.or_else(|| r128(ItemKey::R128TrackGain));
        tags.gain.album = tags.gain.album.or_else(|| r128(ItemKey::R128AlbumGain));
    }
    tags
}

pub fn read(path: &Path, pictures: bool) -> Option<Tags> {
    let Some(part) = cue::part(path) else {
        return read_file(path, pictures);
    };
    let whole = read_file(&part.file, pictures)?;
    let text = |own: String, all| Some(own).filter(|t| !t.is_empty()).or(all);
    let mut tags = Tags {
        number: Some(part.number),
        seconds: (part.end.or(whole.seconds)).map(|end| (end - part.start).max(0.)),
        album: text(part.album, whole.album),
        album_artist: text(part.album_artist, whole.album_artist),
        artist: text(part.artist, whole.artist),
        genre: text(part.genre, whole.genre),
        title: text(part.title, None),
        lyrics: None,
        year: None,
        ..whole
    };
    tags.set("date", &part.date);
    tags.year = tags.year.or(whole.year);
    Some(tags)
}

fn read_file(path: &Path, pictures: bool) -> Option<Tags> {
    let mut file = File::open(path).ok()?;
    let mut head = Vec::new();
    file.by_ref().take(40).read_to_end(&mut head).ok()?;
    file.rewind().ok()?;
    let options = ParseOptions::new().read_cover_art(pictures);
    if head.starts_with(b"\x1a\x45\xdf\xa3") {
        matroska(&mut std::io::BufReader::new(file), pictures)
    } else if head.starts_with(b"caff") {
        caf(&mut std::io::BufReader::new(file))
    } else if head.starts_with(b"OggS") && head.get(28..33) == Some(b"\x7fFLAC") {
        let header = flac_header(&mut std::io::BufReader::new(file))?;
        let probe = Probe::new(header).options(options).guess_file_type().ok()?;
        Some(Tags {
            bitrate_kbps: None,
            ..standard(probe.read().ok()?)
        })
    } else {
        let file = std::io::BufReader::new(file);
        let probe = Probe::new(file).options(options).guess_file_type().ok()?;
        probe.read().ok().map(standard)
    }
}

/// Words from a file next to the track, or from its tags.
pub fn lyrics(path: &Path) -> Option<Lyrics> {
    let beside = |extension| {
        let mut data = Vec::new();
        let file = File::open(path.with_extension(extension)).ok()?;
        file.take(512 * 1024).read_to_end(&mut data).ok()?;
        Some(String::from_utf8_lossy(&data).into_owned())
    };
    beside("lrc")
        .or_else(|| read(path, false)?.lyrics)
        .or_else(|| beside("txt"))
        .map(|text| Lyrics::parse(&text))
        .filter(|lyrics| !lyrics.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data")
            .join(name)
    }

    #[test]
    fn every_container_gives_its_tags() {
        for (name, codec) in [
            ("tagged.mka", "OPUS"),
            ("tagged.webm", "OPUS"),
            ("tagged.caf", "CAF"),
            ("tagged.oga", "FLAC"),
            ("tagged.aac", "AAC"),
            ("tagged.mp2", "MP3"),
        ] {
            let tags = read(&file(name), true).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(tags.title.as_deref(), Some("Tide"), "{name}");
            assert_eq!(tags.artist.as_deref(), Some("Ada"), "{name}");
            assert_eq!(tags.album.as_deref(), Some("Harbour"), "{name}");
            assert_eq!(tags.genre.as_deref(), Some("Jazz"), "{name}");
            assert_eq!(tags.year.as_deref(), Some("2021"), "{name}");
            assert_eq!(tags.number, Some(3), "{name}");
            assert_eq!(tags.codec, codec, "{name}");
            // The stream header of Ogg FLAC does not have to state a length.
            let known = tags.seconds.is_some_and(|s| (s - 0.3).abs() < 0.1);
            assert_eq!(known, name != "tagged.oga", "{name} {:?}", tags.seconds);
            assert_eq!(tags.picture.is_some(), name == "tagged.mka", "{name}");
        }
        assert_eq!(read(&file("tagged.mka"), false).unwrap().picture, None);
    }

    fn part(id: &[u8], body: &[u8]) -> Vec<u8> {
        let size = (body.len() as u32 | 0x1000_0000).to_be_bytes();
        [id, &size, body].concat()
    }

    fn tag(level: u8, fields: &[(&str, &str)]) -> Vec<u8> {
        let mut body = part(&[0x63, 0xC0], &part(&[0x68, 0xCA], &[level]));
        for (name, value) in fields {
            let name = part(&[0x45, 0xA3], name.as_bytes());
            let value = part(&[0x44, 0x87], value.as_bytes());
            body.extend(part(&[0x67, 0xC8], &[name, value].concat()));
        }
        part(&[0x73, 0x73], &body)
    }

    #[test]
    fn matroska_tags_behind_the_audio_separate_album_and_track() {
        let tags = [
            tag(
                50,
                &[
                    ("TITLE", "Record"),
                    ("ARTIST", "Band"),
                    ("DATE_RELEASED", "1999"),
                ],
            ),
            tag(30, &[("TITLE", "Song"), ("PART_NUMBER", "7")]),
        ];
        let tags = part(&[0x12, 0x54, 0xC3, 0x67], &tags.concat());
        let cluster = part(&[0x1F, 0x43, 0xB6, 0x75], &[0; 500]);
        let index = |place: u32| {
            let id = part(&[0x53, 0xAB], &[0x12, 0x54, 0xC3, 0x67]);
            let place = part(&[0x53, 0xAC], &place.to_be_bytes());
            let seek = part(&[0x4D, 0xBB], &[id, place].concat());
            part(&[0x11, 0x4D, 0x9B, 0x74], &seek)
        };
        let place = index(0).len() + cluster.len();
        let body = [index(place as u32), cluster, tags].concat();
        let data = [
            part(&[0x1A, 0x45, 0xDF, 0xA3], &[]),
            part(&[0x18, 0x53, 0x80, 0x67], &body),
        ]
        .concat();
        let found = matroska(&mut Cursor::new(data), true).unwrap();
        assert_eq!(found.title.as_deref(), Some("Song"));
        assert_eq!(found.album.as_deref(), Some("Record"));
        assert_eq!(found.artist.as_deref(), Some("Band"));
        assert_eq!(
            (found.number, found.year.as_deref()),
            (Some(7), Some("1999"))
        );
    }

    #[test]
    fn damaged_files_never_panic() {
        for name in ["tagged.mka", "tagged.caf", "tagged.oga"] {
            let data = std::fs::read(file(name)).unwrap();
            let parse = |data: &[u8]| {
                matroska(&mut Cursor::new(data), true);
                caf(&mut Cursor::new(data));
                flac_header(&mut Cursor::new(data));
            };
            for i in 0..data.len().min(1500) {
                parse(&data[..i]);
                for value in [0, 0x01, 0x7f, 0xff] {
                    let mut broken = data.clone();
                    broken[i] = value;
                    parse(&broken);
                }
            }
        }
    }
}
