//! CUE sheets divide one file into tracks. Such a track has a path of its own below the
//! sheet: `album.cue/03`.
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

const LIMIT: u64 = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    /// The file with the sound, and the seconds of this track in it.
    pub file: PathBuf,
    pub start: f64,
    pub end: Option<f64>,
    pub number: u32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub date: String,
}

pub fn is_sheet(path: &Path) -> bool {
    (path.extension()).is_some_and(|ext| ext.eq_ignore_ascii_case("cue"))
}

fn split(path: &Path) -> Option<(&Path, u32)> {
    let sheet = path.parent().filter(|p| is_sheet(p))?;
    let number = path.file_name()?.to_str()?;
    let digits = number.bytes().all(|b| b.is_ascii_digit());
    Some((sheet, number.parse().ok().filter(|_| digits)?))
}

/// The file on the disk that tells about a track: its sheet, or the track itself.
pub fn holder(path: &Path) -> &Path {
    split(path).map_or(path, |(sheet, _)| sheet)
}

/// `None` for a track with a file of its own.
pub fn part(path: &Path) -> Option<Part> {
    let (sheet, number) = split(path)?;
    read(sheet).into_iter().find(|p| p.number == number)
}

/// The tracks of a sheet with their paths. Empty if every track has its own file.
pub fn parts(sheet: &Path) -> Vec<(PathBuf, Part)> {
    let parts = read(sheet).into_iter();
    parts
        .map(|p| (sheet.join(format!("{:02}", p.number)), p))
        .collect()
}

fn read(sheet: &Path) -> Vec<Part> {
    let mut data = Vec::new();
    let read = File::open(sheet).and_then(|f| f.take(LIMIT).read_to_end(&mut data));
    if read.is_err() {
        return Vec::new();
    }
    let text = match str::from_utf8(&data) {
        Ok(text) => text.trim_start_matches('\u{feff}').to_owned(),
        Err(_) => data.iter().map(|&b| char::from(b)).collect(),
    };
    let mut parts = parse(&text);
    let folder = sheet.parent().unwrap_or(Path::new(""));
    let mut last = (PathBuf::new(), PathBuf::new());
    for part in &mut parts {
        if part.file != last.0 {
            last = (part.file.clone(), find(&folder.join(&part.file), sheet));
        }
        part.file.clone_from(&last.1);
    }
    parts
}

/// Many sheets still name the WAV file from before the compression.
fn find(file: &Path, sheet: &Path) -> PathBuf {
    const OTHERS: [&str; 8] = ["flac", "wav", "m4a", "mp3", "ogg", "opus", "aiff", "caf"];
    if file.is_file() {
        return file.to_owned();
    }
    let mut others = [file, sheet]
        .into_iter()
        .flat_map(|name| OTHERS.map(|ext| name.with_extension(ext)));
    others.find(|p| p.is_file()).unwrap_or(file.to_owned())
}

fn words(line: &str) -> (&str, &str) {
    let line = line.trim();
    let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    (word, rest.trim())
}

/// Text in quotes, or the first word.
fn value(text: &str) -> &str {
    match text.strip_prefix('"') {
        Some(text) => text.rsplit_once('"').map_or(text, |(text, _)| text),
        None => text,
    }
}

/// Minutes, seconds and the 75 frames of a second on a CD.
fn time(text: &str) -> Option<f64> {
    let mut numbers = text.split(':').map(|n| n.parse::<u32>().ok());
    let [minutes, seconds, frames] = std::array::from_fn(|_| numbers.next().flatten());
    Some(f64::from(minutes?) * 60. + f64::from(seconds?) + f64::from(frames?) / 75.)
}

fn parse(text: &str) -> Vec<Part> {
    let mut album = Part::default();
    let mut parts: Vec<Part> = Vec::new();
    // Tracks without a start are no sound.
    let mut started = false;
    let mut file = PathBuf::new();
    for line in text.lines() {
        let (word, rest) = words(line);
        let word = word.to_ascii_uppercase();
        let current = parts.last_mut().filter(|_| !started || word != "FILE");
        match (word.as_str(), current) {
            ("FILE", _) => {
                let name = match rest.rfind('"') {
                    Some(end) if rest.starts_with('"') && end > 0 => &rest[1..end],
                    _ => rest.rsplit_once(char::is_whitespace).map_or(rest, |r| r.0),
                };
                file = PathBuf::from(name.replace('\\', "/"));
            }
            ("TRACK", _) => {
                let (number, kind) = words(rest);
                if !started {
                    parts.pop();
                }
                started = false;
                let audio = kind.eq_ignore_ascii_case("AUDIO");
                parts.push(Part {
                    number: number.parse().ok().filter(|_| audio).unwrap_or(0),
                    ..Part::default()
                });
            }
            ("INDEX", Some(part)) if !started && part.number > 0 => {
                let (number, at) = words(rest);
                if let (Ok(1), Some(at)) = (number.parse::<u32>(), time(at)) {
                    part.start = at;
                    part.file.clone_from(&file);
                    started = true;
                }
            }
            ("TITLE", Some(part)) => part.title = value(rest).into(),
            ("PERFORMER", Some(part)) => part.artist = value(rest).into(),
            ("TITLE", None) => album.album = value(rest).into(),
            ("PERFORMER", None) => album.album_artist = value(rest).into(),
            ("REM", None) => match words(rest) {
                (name, text) if name.eq_ignore_ascii_case("GENRE") => {
                    album.genre = value(text).into();
                }
                (name, text) if name.eq_ignore_ascii_case("DATE") => {
                    album.date = value(text).into();
                }
                _ => {}
            },
            _ => {}
        }
    }
    if !started {
        parts.pop();
    }
    for i in 0..parts.len() {
        let next = parts.get(i + 1).filter(|n| n.file == parts[i].file);
        let end = next.map(|n| n.start);
        let part = &mut parts[i];
        part.end = end;
        for (own, all) in [
            (&mut part.artist, &album.album_artist),
            (&mut part.album, &album.album),
            (&mut part.album_artist, &album.album_artist),
            (&mut part.genre, &album.genre),
            (&mut part.date, &album.date),
        ] {
            if own.is_empty() {
                own.clone_from(all);
            }
        }
    }
    // A damaged sheet must not hide the file.
    let sound = parts
        .iter()
        .all(|p| p.end.is_none_or(|end| end > p.start) && !p.file.as_os_str().is_empty());
    let whole = |file: &Path| parts.iter().filter(|p| p.file == file).count() == 1;
    if !sound || parts.iter().all(|p| whole(&p.file)) {
        return Vec::new();
    }
    parts
}

#[test]
fn a_sheet_gives_its_tracks() {
    let text = "REM GENRE Jazz\nREM DATE 1999\nPERFORMER \"Band\"\nTITLE \"The \"Big\" One\"\n\
        FILE \"CD 1.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"First\"\n    INDEX 01 00:00:00\n\
        \x20 TRACK 02 AUDIO\n    TITLE \"Second\"\n    PERFORMER \"Guest\"\n    INDEX 00 03:58:00\n\
        \x20   INDEX 01 04:00:15\n  TRACK 03 MODE1/2352\n    INDEX 01 09:00:00\n";
    let parts = parse(text);
    assert_eq!(parts.len(), 2);
    assert_eq!((parts[0].start, parts[0].end), (0., Some(240.2)));
    assert_eq!((parts[1].number, parts[1].end), (2, None));
    assert_eq!(parts[0].file, Path::new("CD 1.wav"));
    let names: Vec<_> = parts.iter().map(|p| (&*p.title, &*p.artist)).collect();
    assert_eq!(names, [("First", "Band"), ("Second", "Guest")]);
    assert_eq!(parts[1].album, "The \"Big\" One");
    assert_eq!((&*parts[1].genre, &*parts[1].date), ("Jazz", "1999"));
    // One file per track needs no sheet.
    let single = "FILE \"1.flac\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n\
        FILE \"2.flac\" WAVE\nTRACK 02 AUDIO\nINDEX 01 00:00:00\n";
    assert!(parse(single).is_empty());
    let backwards = "FILE a.wav WAVE\nTRACK 01 AUDIO\nINDEX 01 05:00:00\n\
        TRACK 02 AUDIO\nINDEX 01 01:00:00\n";
    assert!(parse(backwards).is_empty());
    assert!(parse("TRACK 01 AUDIO\nTITLE").is_empty());
}

#[test]
fn only_numbers_below_a_sheet_are_parts() {
    let path = Path::new("/m/a.CUE/03");
    assert_eq!(split(path), Some((Path::new("/m/a.CUE"), 3)));
    assert_eq!(holder(path), Path::new("/m/a.CUE"));
    for other in ["/m/a.cue/03.flac", "/m/a/03", "/m/a.cue", "/m/a.cue/+3"] {
        assert_eq!(holder(Path::new(other)), Path::new(other));
    }
}

#[test]
fn the_parts_of_a_file_join_without_a_gap() {
    let folder = tempfile::tempdir().unwrap();
    let rate = 44_100u32;
    let samples: Vec<i16> = (0..rate * 3).map(|n| (n % 30_000) as i16).collect();
    let size = samples.len() as u32 * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend((size + 36).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend(size.to_le_bytes());
    wav.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    std::fs::write(folder.path().join("cd.wav"), wav).unwrap();
    let sheet = folder.path().join("cd.cue");
    // The compressed file has another name than the sheet knows.
    let text = "FILE \"cd.ape\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\n\
        TRACK 02 AUDIO\nINDEX 01 00:01:07\n";
    std::fs::write(&sheet, text).unwrap();
    let parts = parts(&sheet);
    let mut heard = Vec::new();
    for (path, _) in &parts {
        let track = crate::open_file(path, 0.).unwrap();
        heard.push(track.duration().unwrap());
        heard.extend(track.samples().map(f64::from));
    }
    let second = heard.split_off(1 + (rate as usize * 82).div_ceil(75));
    assert!((heard[0] - 82. / 75.).abs() < 1e-6 && (second[0] - 143. / 75.).abs() < 1e-3);
    let all: Vec<_> = heard[1..].iter().chain(&second[1..]).collect();
    assert_eq!(all.len(), samples.len());
    for (sample, heard) in samples.iter().zip(all) {
        assert!((f64::from(*sample) / 32768. - heard).abs() < 1e-4);
    }
    // Seeking stays inside the track.
    let late = crate::open_file(&parts[0].0, 1.).unwrap();
    assert_eq!(
        late.samples().count(),
        (7. / 75. * f64::from(rate)) as usize
    );
}
