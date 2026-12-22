//! Shared interface for iOS and Android hosts.

#[cfg(target_os = "android")]
mod android;
mod downloads;
mod library;
mod listening;
mod tags;

use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};

use ferrodeck_audio::{Player, Prepared, response_db};
use ferrodeck_cache::Cache;
use ferrodeck_playlists::Track as MusicTrack;
use ferrodeck_providers::{Gain, Session, Transfer};
use library::MusicLibrary;
use listening::Note;

uniffi::setup_scaffolding!();

#[derive(uniffi::Record)]
pub struct CoverPalette {
    pub tint: u32,
    pub light: u32,
    pub dark: u32,
}

#[uniffi::export]
pub fn playlist_service(provider: String, id: String) -> String {
    ferrodeck_providers::playlist_service(&provider, &id).into()
}

#[uniffi::export]
pub fn cover_palette(pixels: Vec<u32>) -> Option<CoverPalette> {
    let [tint, light, dark] = ferrodeck_core::cover_palette(pixels)?;
    Some(CoverPalette { tint, light, dark })
}

#[uniffi::export]
pub fn translate_message(language: String, message: String) -> String {
    ferrodeck_core::i18n::message(&language, &message)
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum PlaybackError {
    #[error("Invalid value for {field}")]
    InvalidValue { field: String },
    #[error("{reason}")]
    Audio { reason: String },
    #[error("Playback unavailable")]
    Unavailable,
}

impl PlaybackError {
    fn invalid(field: &str) -> Self {
        Self::InvalidValue {
            field: field.into(),
        }
    }
}

impl From<String> for PlaybackError {
    fn from(reason: String) -> Self {
        Self::Audio { reason }
    }
}

#[derive(uniffi::Record)]
pub struct PlaybackStatus {
    pub playing: bool,
    pub finished: bool,
    pub device_failed: bool,
    pub position_seconds: f64,
    pub duration_seconds: Option<f64>,
    pub sample_rate: u32,
    pub output_rate: u32,
    pub interrupted: bool,
    pub peak_left: f32,
    pub peak_right: f32,
    /// What a radio station plays now.
    pub live_title: Option<String>,
}

/// Play every track, or every album, at the same loudness.
#[derive(Clone, Copy, Default, PartialEq, uniffi::Enum)]
pub enum Loudness {
    #[default]
    Off,
    Track,
    Album,
}

impl Loudness {
    fn level(self, gain: &Gain) -> f32 {
        let track = gain.track.map(|db| (db, gain.track_peak));
        let album = gain.album.map(|db| (db, gain.album_peak));
        match self {
            Self::Off => None,
            Self::Track => track.or(album),
            Self::Album => album.or(track),
        }
        .map_or(1., |(db, peak)| ferrodeck_audio::loudness(db, peak))
    }
}

fn clock_ms() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| d.as_millis() as u64)
}

#[uniffi::export(callback_interface)]
pub trait PlaybackListener: Send + Sync {
    /// Enqueue a status check on the host. Never call back into playback from this thread.
    fn finished(&self);
}

struct Stream {
    cache: Cache,
    session: Session,
    id: String,
    transfer: Transfer,
    /// The most that a stream may use, or zero.
    kbps: u32,
    seekable: bool,
}

// Keep the exact playing session until the background save completes.
#[derive(uniffi::Object)]
pub struct BookProgress {
    session: Session,
    id: String,
    seconds: f64,
    duration: f64,
}

#[uniffi::export]
impl BookProgress {
    pub fn save(&self) -> Result<(), PlaybackError> {
        Ok(self
            .session
            .progress(&self.id, self.seconds, self.duration)?)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.transfer.cancel();
    }
}

impl Stream {
    fn prepare(&mut self, seconds: f64) -> Result<Prepared, PlaybackError> {
        let transfer = Transfer::default();
        if self.session.is_live() {
            let stream = self.session.stream(&self.id, transfer.clone())?;
            let input = Prepared::from_reader(stream, None, false, 0.)?;
            self.transfer.cancel();
            self.transfer = transfer;
            return Ok(input);
        }
        let ready = self
            .session
            .prepare(&self.cache, &self.id, seconds, self.kbps, &transfer)?;
        self.transfer.cancel();
        self.transfer = transfer;
        self.seekable = ready.seekable;
        Ok(ready.input)
    }
}

#[derive(Default)]
struct Engine {
    stream: Option<Stream>,
    player: Player,
    loudness: Loudness,
    /// Of the current track.
    gain: Gain,
    title: Option<String>,
    reporting: bool,
    /// The server that the current track is from.
    owner: Option<(Session, String)>,
    /// Books keep a position instead of plays.
    book: bool,
    listening: Option<Sender<Note>>,
}

impl Engine {
    // A lost device or connection leaves the track unfinished.
    fn completed(&self) -> bool {
        self.player.completed() && !self.stream.as_ref().is_some_and(|s| s.transfer.failed())
    }

    fn end(&self) -> f64 {
        match self.player.duration() {
            Some(duration) if self.completed() => duration,
            _ => self.player.position(),
        }
    }

    /// Before another track opens, or none.
    fn leave(&mut self) {
        if let Some(listening) = self.listening.take() {
            let _ = listening.send(Note::End(self.end()));
        }
        self.owner = None;
        self.title = None;
    }

    fn look(&self) {
        if let Some(listening) = &self.listening {
            let _ = listening.send(Note::Look);
        }
    }
}

#[uniffi::export]
pub fn eq_curve(bands: Vec<f32>, rate: u32) -> Vec<f32> {
    let Ok(bands) = <[f32; 10]>::try_from(bands) else {
        return Vec::new();
    };
    let rate = if rate == 0 { 48000. } else { f64::from(rate) };
    (0..96)
        .map(|i| {
            let hz = 20. * 1000_f64.powf(f64::from(i) / 95.);
            response_db(&bands, hz, rate).clamp(-12., 12.) as f32
        })
        .collect()
}

/// Create once per audio session and retain across view changes.
#[derive(Default, uniffi::Object)]
pub struct Playback {
    player: Arc<Mutex<Engine>>,
}

impl Playback {
    fn lock(&self) -> Result<MutexGuard<'_, Engine>, PlaybackError> {
        self.player.lock().map_err(|_| PlaybackError::Unavailable)
    }

    fn listen(&self, state: &mut Engine) {
        if state.reporting
            && !state.book
            && state.listening.is_none()
            && let Some((session, id)) = state.owner.clone()
        {
            let weak = Arc::downgrade(&self.player);
            state.listening = Some(listening::listen(weak, session, id));
        }
        state.look();
    }
}

impl Playback {
    fn start_file(
        &self,
        state: &mut Engine,
        path: &Path,
        seconds: f64,
    ) -> Result<(), PlaybackError> {
        state.stream = None;
        let level = state.loudness.level(&state.gain);
        state.player.open(path, seconds, level)?;
        self.listen(state);
        Ok(())
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        if let Ok(mut state) = self.player.lock() {
            state.leave();
        }
    }
}

#[uniffi::export]
impl Playback {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set_listener(&self, listener: Box<dyn PlaybackListener>) -> Result<(), PlaybackError> {
        self.lock()?.player.on_finished(move || listener.finished());
        Ok(())
    }

    /// Start a local file. The host maintains file access.
    pub fn open(&self, path: String) -> Result<(), PlaybackError> {
        let path = Path::new(&path);
        if !path.is_file() {
            return Err(PlaybackError::invalid("path"));
        }
        let mut state = self.lock()?;
        state.leave();
        state.gain = tags::gain(path);
        self.start_file(&mut state, path, 0.)
    }

    pub fn open_stream(
        &self,
        library: Arc<MusicLibrary>,
        track: MusicTrack,
        seconds: f64,
        kbps: u32,
    ) -> Result<(), PlaybackError> {
        if !seconds.is_finite() || seconds < 0. {
            return Err(PlaybackError::invalid("seconds"));
        }
        let found = library.find(&track);
        let book = track.provider.starts_with("Audiobookshelf");
        let owner = (found.as_ref().ok())
            .filter(|(session, _)| !session.is_live())
            .map(|(session, info)| (session.clone(), info.id.clone()));
        if let Some(file) = library.downloads.file(&track) {
            let mut state = self.lock()?;
            state.leave();
            let served = found.map(|(_, info)| info.gain).unwrap_or_default();
            state.gain = Some(served)
                .filter(|gain| *gain != Gain::default())
                .unwrap_or_else(|| tags::gain(&file));
            state.owner = owner;
            state.book = book;
            return self.start_file(&mut state, &file, seconds);
        }
        let (session, mut info) = found?;
        // Saved tracks and the lists of Plex come without their loudness.
        if self.lock()?.loudness != Loudness::Off
            && info.gain == Gain::default()
            && let Ok(Some(details)) = session.details(&info.id)
        {
            info = details;
        }
        let mut stream = Stream {
            cache: library.cache.clone(),
            session,
            id: info.id,
            transfer: Transfer::default(),
            kbps,
            seekable: true,
        };
        let input = stream.prepare(seconds)?;
        let mut state = self.lock()?;
        state.leave();
        state.gain = info.gain;
        state.owner = owner;
        state.book = book;
        state.stream = Some(stream);
        let level = state.loudness.level(&state.gain);
        state.player.start(input.with_gain(level), false)?;
        self.listen(&mut state);
        Ok(())
    }

    pub fn play(&self) -> Result<(), PlaybackError> {
        let mut state = self.lock()?;
        let completed = state.completed();
        let level = state.loudness.level(&state.gain);
        let Engine { stream, player, .. } = &mut *state;
        if let Some(stream) = stream
            && (player.finished() || player.output_rate().is_none())
        {
            let seconds = if completed || !stream.seekable {
                0.
            } else {
                player.position()
            };
            player.start(stream.prepare(seconds)?.with_gain(level), false)?;
        } else if !player.playing() {
            player.toggle()?;
        }
        self.listen(&mut state);
        Ok(())
    }

    pub fn pause(&self) -> Result<(), PlaybackError> {
        let mut state = self.lock()?;
        let Engine { stream, player, .. } = &mut *state;
        if let Some(stream) = stream
            && stream.session.is_live()
        {
            // A pause would only collect what is on the air now.
            stream.transfer.cancel();
            player.release();
        } else if player.playing() {
            player.toggle()?;
        }
        state.look();
        Ok(())
    }

    pub fn book_progress(&self) -> Result<Option<Arc<BookProgress>>, PlaybackError> {
        let state = self.lock()?;
        let player = &state.player;
        let (Some((session, id)), Some(duration)) =
            (&state.owner, player.duration().filter(|d| *d > 0.))
        else {
            return Ok(None);
        };
        let seconds = if state.completed() {
            duration
        } else {
            player.position().clamp(0., duration)
        };
        Ok(Some(Arc::new(BookProgress {
            session: session.clone(),
            id: id.clone(),
            seconds,
            duration,
        })))
    }

    pub fn stop(&self) -> Result<(), PlaybackError> {
        let mut state = self.lock()?;
        state.leave();
        state.stream = None;
        state.player.stop();
        Ok(())
    }

    pub fn seek(&self, seconds: f64) -> Result<(), PlaybackError> {
        if !seconds.is_finite() || seconds < 0. {
            return Err(PlaybackError::invalid("seconds"));
        }
        let mut state = self.lock()?;
        let level = state.loudness.level(&state.gain);
        let Engine { stream, player, .. } = &mut *state;
        if let Some(stream) = stream {
            let input = stream.prepare(seconds)?.with_gain(level);
            player.start(input, !player.playing())?;
        } else {
            player.seek(seconds)?;
        }
        Ok(())
    }

    /// Linear volume from 0 to 1.
    pub fn set_volume(&self, volume: f32) -> Result<(), PlaybackError> {
        if !(0.0..=1.0).contains(&volume) {
            return Err(PlaybackError::invalid("volume"));
        }
        self.lock()?.player.set_volume(volume);
        Ok(())
    }

    pub fn set_loudness(&self, mode: Loudness) -> Result<(), PlaybackError> {
        let mut state = self.lock()?;
        state.loudness = mode;
        let level = mode.level(&state.gain);
        state.player.set_gain(level);
        Ok(())
    }

    /// Tell the server that owns a track about its plays.
    pub fn set_reporting(&self, on: bool) -> Result<(), PlaybackError> {
        let mut state = self.lock()?;
        state.reporting = on;
        if on {
            self.listen(&mut state);
        } else if let Some(listening) = state.listening.take() {
            let _ = listening.send(Note::End(state.end()));
        }
        Ok(())
    }

    /// Ten bands from 31.25 Hz to 16 kHz at ±12 dB. Preamp from -24 to +12 dB.
    /// Set all values to zero to bypass the EQ.
    pub fn set_eq(&self, bands: Vec<f32>, preamp: f32) -> Result<(), PlaybackError> {
        if !(-24.0..=12.0).contains(&preamp) {
            return Err(PlaybackError::invalid("preamp"));
        }
        let bands = <[f32; 10]>::try_from(bands)
            .ok()
            .filter(|bands| bands.iter().all(|gain| (-12.0..=12.0).contains(gain)))
            .ok_or_else(|| PlaybackError::invalid("bands"))?;
        self.lock()?.player.set_eq(bands, preamp);
        Ok(())
    }

    pub fn spectrum(&self) -> Result<Vec<f32>, PlaybackError> {
        Ok(self.lock()?.player.spectrum().unwrap_or_default())
    }

    /// Levels are linear peaks since the last read.
    pub fn status(&self) -> Result<PlaybackStatus, PlaybackError> {
        let mut state = self.lock()?;
        let title = state.stream.as_ref().and_then(|s| s.transfer.title());
        state.title = title.or(state.title.take());
        let player = &state.player;
        let [peak_left, peak_right] = player.peaks();
        let playing = player.playing();
        let finished = player.finished();
        Ok(PlaybackStatus {
            playing: playing && !finished,
            finished,
            device_failed: player.device_failed(),
            position_seconds: player.position(),
            duration_seconds: player.duration(),
            sample_rate: player.sample_rate(),
            output_rate: player.output_rate().unwrap_or(48000),
            interrupted: finished && state.stream.as_ref().is_some_and(|s| s.transfer.failed()),
            peak_left,
            peak_right,
            live_title: state.title.clone().filter(|title| !title.is_empty()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_session_needs_no_device() {
        let playback = Playback::new();
        assert!(playback.book_progress().unwrap().is_none());
        playback.pause().unwrap();
        assert!(playback.open(String::new()).is_err());
        assert!(matches!(playback.play(), Err(PlaybackError::Audio { .. })));
        assert!(playback.seek(1.).is_err());
        playback.stop().unwrap();
        let status = playback.status().unwrap();
        assert!(!status.playing && !status.finished && !status.device_failed);
        assert_eq!(status.duration_seconds, None);
        assert_eq!([status.peak_left, status.peak_right], [0.; 2]);
    }

    #[test]
    fn validate_mobile_controls() {
        let playback = Playback::new();
        assert_eq!(eq_curve(vec![0.; 10], 0), vec![0.; 96]);
        assert!(
            eq_curve(vec![1.; 10], 44100)
                .iter()
                .all(|v| v.is_finite() && *v > 0.)
        );
        assert!(playback.set_volume(f32::NAN).is_err());
        assert!(playback.set_eq(vec![0.; 9], 0.).is_err());
        assert!(playback.set_eq(vec![f32::INFINITY; 10], 0.).is_err());
        assert!(playback.set_eq(vec![0.; 10], -25.).is_err());
        playback.set_eq(vec![-12.; 10], -24.).unwrap();
        playback.set_eq(vec![12.; 10], 12.).unwrap();
    }
}
