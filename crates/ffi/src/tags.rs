//! What the platforms do not read from files: loudness and lyrics.
use ferrodeck_providers::Gain;
use lofty::{
    config::ParseOptions,
    file::TaggedFileExt,
    probe::Probe,
    tag::{ItemKey, Tag},
};
use std::{fs::File, io::BufReader, path::Path};

fn read(path: &Path) -> Option<Tag> {
    let options = ParseOptions::new().read_cover_art(false);
    let probe = Probe::new(BufReader::new(File::open(path).ok()?)).options(options);
    let file = probe.guess_file_type().ok()?.read().ok()?;
    file.primary_tag().or_else(|| file.first_tag()).cloned()
}

fn number(text: &str) -> Option<f32> {
    let text = text.trim().trim_end_matches(|c: char| c.is_alphabetic());
    text.trim().parse().ok().filter(|n: &f32| n.is_finite())
}

pub fn gain(path: &Path) -> Gain {
    let Some(tag) = read(path) else {
        return Gain::default();
    };
    let value = |key| number(tag.get_string(key)?);
    // Opus counts in 1/256 dB towards a level 5 dB below ReplayGain.
    let r128 = |key| Some(value(key)? / 256. + 5.);
    Gain {
        track: value(ItemKey::ReplayGainTrackGain).or_else(|| r128(ItemKey::R128TrackGain)),
        track_peak: value(ItemKey::ReplayGainTrackPeak),
        album: value(ItemKey::ReplayGainAlbumGain).or_else(|| r128(ItemKey::R128AlbumGain)),
        album_peak: value(ItemKey::ReplayGainAlbumPeak),
    }
}

pub fn lyrics(path: &Path) -> Option<String> {
    let tag = read(path)?;
    let text = (tag.get_string(ItemKey::Lyrics)).or_else(|| tag.get_string(ItemKey::UnsyncLyrics));
    text.map(Into::into)
}
