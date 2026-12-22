use std::{io::Cursor, path::Path};

use ferrodeck_playlists::Track as Entry;
use ferrodeck_providers::Track;
use image::{ImageReader, Limits, RgbaImage};
use slint::{Color, Image, SharedPixelBuffer};

use crate::{NowPlaying, tags};

pub fn file_entry(path: &Path) -> Entry {
    Entry {
        path: std::path::absolute(path)
            .unwrap_or_else(|_| path.to_owned())
            .to_string_lossy()
            .into_owned(),
        title: stem(path),
        ..Default::default()
    }
}

/// Read the tags now if the background scan has not reached this file yet.
pub fn tagged(entry: Entry) -> Entry {
    let path = Path::new(&entry.path);
    if entry == file_entry(path) {
        local(path)
    } else {
        entry
    }
}

pub fn local(path: &Path) -> Entry {
    // The queue needs neither embedded artwork nor decoded audio.
    let mut entry = file_entry(path);
    if let Some(tags) = tags::read(path, false) {
        entry.duration = tags.seconds.map(|s| s as u32).filter(|&n| n > 0);
        if let Some(title) = tags.title.filter(|s| !s.trim().is_empty()) {
            entry.title = title;
        }
        entry.artist = tags.artist.unwrap_or_default();
        entry.album = tags.album.unwrap_or_default();
    }
    entry
}

fn palette(image: &RgbaImage) -> [Color; 3] {
    let samples = |side: u32| (0..side).step_by(side.div_ceil(32).max(1) as usize);
    let pixels = samples(image.height()).flat_map(|y| {
        samples(image.width()).map(move |x| {
            let [r, g, b, a] = image.get_pixel(x, y).0;
            u32::from_be_bytes([a, r, g, b])
        })
    });
    ferrodeck_core::cover_palette(pixels)
        .unwrap_or_default()
        .map(Color::from_argb_encoded)
}

impl NowPlaying {
    pub fn set_artwork(&mut self, image: RgbaImage) {
        [self.tint, self.light_accent, self.dark_accent] = palette(&image);
        self.cover = artwork(image);
    }

    /// Tracks of one album share the picture until their own arrives.
    pub fn keep_cover(&mut self, last: &Self) {
        if self.cover.size().width == 0
            && !self.album.is_empty()
            && (&self.album, &self.artist) == (&last.album, &last.artist)
        {
            self.cover = last.cover.clone();
            self.tint = last.tint;
            self.light_accent = last.light_accent;
            self.dark_accent = last.dark_accent;
        }
    }
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub fn decode_art(data: &[u8], size: u32) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(48 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    Some(if image.width().max(image.height()) > size {
        image.thumbnail(size, size).into_rgba8()
    } else {
        image.into_rgba8()
    })
}

#[derive(Default)]
pub struct Metadata {
    pub title: String,
    pub artist: String,
    album: String,
    tags: String,
    codec: String,
    bit_depth: Option<u32>,
    sample_rate: Option<u32>,
    bitrate_kbps: Option<u32>,
    art: Option<RgbaImage>,
}

fn details(number: Option<u32>, year: Option<String>, genre: Option<String>) -> String {
    [number.map(|t| format!("#{t}")), year, genre]
        .into_iter()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("   ·   ")
}

impl Metadata {
    pub fn server(track: &Track, mime: &str) -> Self {
        let codec = match mime {
            "audio/mpeg" => "MPEG",
            "audio/ogg" | "application/ogg" => "Ogg",
            "audio/wav" | "audio/x-wav" | "audio/wave" => "WAV",
            "audio/mp4" | "audio/x-m4a" => "M4A",
            "audio/flac" | "audio/x-flac" => "FLAC",
            "audio/aac" => "AAC",
            "audio/opus" => "Opus",
            "audio/aiff" | "audio/x-aiff" => "AIFF",
            "audio/x-caf" => "CAF",
            "audio/matroska" | "audio/x-matroska" => "Matroska",
            _ => "Stream",
        };
        Self {
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            tags: details(
                track.number,
                track.year.map(|y| y.to_string()),
                track.genre.clone(),
            ),
            codec: codec.into(),
            bit_depth: track.bit_depth,
            bitrate_kbps: track.bitrate_kbps,
            ..Self::default()
        }
    }

    /// Shown for a restored server track until it plays again.
    pub fn saved(track: &Entry) -> Self {
        Self {
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            codec: "Stream".into(),
            ..Self::default()
        }
    }

    pub fn source_rate(&mut self, rate: u32) {
        self.sample_rate = (rate > 0).then_some(rate);
    }

    pub fn read(path: &Path) -> Self {
        let tags = tags::read(path, true).unwrap_or_default();
        let title = tags.title.filter(|s| !s.trim().is_empty());
        Self {
            title: title.unwrap_or_else(|| stem(path)),
            artist: tags.artist.unwrap_or_default(),
            album: tags.album.unwrap_or_default(),
            tags: details(tags.number, tags.year, tags.genre),
            codec: tags.codec,
            bit_depth: tags.bit_depth,
            sample_rate: tags.sample_rate,
            bitrate_kbps: tags.bitrate_kbps,
            art: tags.picture.and_then(|data| decode_art(&data, 640)),
        }
    }

    pub fn view(self, source: &str) -> NowPlaying {
        let mut format = vec![self.codec];
        if let Some(depth) = self.bit_depth {
            format.push(format!("{depth} bit"));
        }
        if let Some(rate) = self.sample_rate {
            format.push(format!("{} kHz", f64::from(rate) / 1000.));
        }
        if let Some(bitrate) = self.bitrate_kbps {
            format.push(format!("{bitrate} kbps"));
        }
        let mut view = NowPlaying {
            title: self.title.into(),
            artist: self.artist.into(),
            album: self.album.into(),
            format: format.join(" / ").into(),
            tags: self.tags.into(),
            source: source.into(),
            ..Default::default()
        };
        if let Some(image) = self.art {
            view.set_artwork(image);
        }
        view
    }
}

/// The software renderer cannot clip to rounded corners, so the picture carries them.
fn round_corners(img: &mut RgbaImage) {
    let (w, h) = img.dimensions();
    let radius = w.min(h) as f32 * 0.04;
    let n = radius.ceil() as u32;
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (radius - x as f32 - 0.5, radius - y as f32 - 0.5);
            let cover = (radius + 0.5 - dx.hypot(dy)).clamp(0., 1.);
            if dx <= 0. || dy <= 0. || cover == 1. {
                continue;
            }
            for (x, y) in [
                (x, y),
                (w - 1 - x, y),
                (x, h - 1 - y),
                (w - 1 - x, h - 1 - y),
            ] {
                let alpha = &mut img.get_pixel_mut(x, y).0[3];
                *alpha = (f32::from(*alpha) * cover) as u8;
            }
        }
    }
}

pub fn artwork(mut img: RgbaImage) -> Image {
    round_corners(&mut img);
    Image::from_rgba8(SharedPixelBuffer::clone_from_slice(
        img.as_raw(),
        img.width(),
        img.height(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tint_ignores_neutral_and_transparent_pixels() {
        let mut pixels = RgbaImage::from_pixel(32, 32, image::Rgba([90, 90, 90, 255]));
        pixels.put_pixel(1, 1, image::Rgba([200, 0, 0, 0]));
        assert_eq!(palette(&pixels), [Color::default(); 3]);
        pixels.put_pixel(2, 2, image::Rgba([80, 120, 240, 255]));
        assert_eq!(palette(&pixels)[0], Color::from_rgb_u8(80, 120, 240));
    }

    #[test]
    fn only_the_corners_of_a_cover_become_transparent() {
        for (w, h) in [(1, 1), (3, 200), (200, 200)] {
            let mut img = RgbaImage::from_pixel(w, h, image::Rgba([9, 9, 9, 255]));
            round_corners(&mut img);
            assert_eq!(img.get_pixel(w / 2, h / 2).0[3], 255);
            let corners = [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)];
            let alpha = corners.map(|(x, y)| img.get_pixel(x, y).0[3]);
            assert!(alpha.iter().all(|a| *a == alpha[0] && (w < 200 || *a < 20)));
        }
    }

    #[test]
    fn server_tags_and_decoded_rate_share_the_local_format() {
        let track = Track {
            number: Some(5),
            year: Some(2024),
            genre: Some("Jazz".into()),
            bit_depth: Some(16),
            bitrate_kbps: Some(835),
            ..Track::default()
        };
        let mut info = Metadata::server(&track, "audio/flac");
        info.source_rate(44100);
        let view = info.view("Server");
        assert_eq!(view.tags, "#5   ·   2024   ·   Jazz");
        assert_eq!(view.format, "FLAC / 16 bit / 44.1 kHz / 835 kbps");
        let empty = Metadata::server(&Track::default(), "").view("Server");
        assert!(empty.tags.is_empty());
        assert_eq!(empty.format, "Stream");
    }

    #[test]
    fn unscanned_files_are_tagged_before_saving_and_known_titles_stay() {
        // One second of 8 kHz mono PCM.
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend(b"\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0");
        wav.resize(wav.len() + 8000, 128);
        let path =
            std::env::temp_dir().join(format!("ferrodeck-tagged-{}.wav", std::process::id()));
        std::fs::write(&path, wav).unwrap();
        let mut entry = file_entry(&path);
        let saved = tagged(entry.clone());
        std::fs::remove_file(&path).unwrap();
        assert_eq!((entry.duration, saved.duration), (None, Some(1)));
        entry.title = "Imported".into();
        assert_eq!(tagged(entry.clone()), entry);
    }

    #[test]
    fn malformed_art_and_missing_tags_do_not_lose_title() {
        assert!(decode_art(b"not an image", 640).is_none());
        assert_eq!(Metadata::read(Path::new("Track 01.flac")).title, "Track 01");
    }

    #[test]
    fn a_cover_stays_only_within_the_same_album() {
        let named = |artist: &str, album: &str| NowPlaying {
            artist: artist.into(),
            album: album.into(),
            ..Default::default()
        };
        let mut last = named("Artist", "Album");
        last.set_artwork(RgbaImage::new(4, 4));
        for (mut next, width) in [
            (named("Artist", "Album"), 4),
            (named("Other", "Album"), 0),
            (named("Artist", "Next"), 0),
        ] {
            next.keep_cover(&last);
            assert_eq!(next.cover.size().width, width);
        }
        let mut unnamed = named("", "");
        unnamed.keep_cover(&unnamed.clone());
        assert_eq!(unnamed.cover.size().width, 0);
    }
}
