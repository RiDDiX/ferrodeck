//! Shared interfaces for metadata, sign-in and playback.

pub struct Service {
    pub name: &'static str,
    pub method: &'static str,
    pub detail: &'static str,
    pub url: Option<&'static str>,
}

/// Loudness correction in dB with linear peaks, from tags or the server.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gain {
    pub track: Option<f32>,
    pub track_peak: Option<f32>,
    pub album: Option<f32>,
    pub album_peak: Option<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover_id: Option<String>,
    pub number: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub bit_depth: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    /// Length in seconds.
    pub length: Option<u32>,
    pub gain: Gain,
    pub favorite: bool,
}
