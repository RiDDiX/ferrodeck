use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use ferrodeck_cache::Cache;
use rodio::conversions::{ChannelCountConverter, SampleRateConverter};
use rodio::{Decoder, Source};
use rtrb::{Consumer, RingBuffer};

use crate::opus::{self, Opus};
use crate::{EQ_HZ, band};

type Stereo = [f32; 2];
type OnFinished = Arc<dyn Fn() + Send + Sync>;
pub(crate) trait Media: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> Media for T {}
type Input = Box<dyn Source + Send>;

/// Opening and seeking can block. Wait for device approval before playback.
pub struct Prepared {
    input: Input,
    position: f64,
}

impl Prepared {
    /// A complete hit needs neither a server session nor a range request.
    pub fn cached<R: Read + Seek + Send + Sync + 'static>(
        cache: &Cache,
        scope: &str,
        id: &str,
        seconds: f64,
        open: impl FnOnce() -> Result<(Option<u64>, bool, String, R), String>,
    ) -> Result<(Self, String, bool), String> {
        if let Some((file, length, mime)) = cache.audio(scope, id) {
            match Self::from_reader(file, Some(length), true, seconds) {
                Ok(input) => return Ok((input, mime.into(), true)),
                Err(error) if seconds != 0. => return Err(error),
                Err(_) => {
                    let _ = cache.remove_audio(scope, id);
                }
            }
        }
        let (length, ranges, mime, source) = open()?;
        let reader = cache.record(scope, id, length, &mime, source);
        let input = Self::from_reader(reader, length, ranges, seconds).inspect_err(|_| {
            if seconds == 0. {
                let _ = cache.remove_audio(scope, id);
            }
        })?;
        Ok((input, mime, length.is_some()))
    }

    pub fn from_reader(
        reader: impl Read + Seek + Send + Sync + 'static,
        bytes: Option<u64>,
        random_access: bool,
        seconds: f64,
    ) -> Result<Self, String> {
        let reader: Box<dyn Media> = Box::new(reader);
        let mut reader = BufReader::new(reader);
        let head = reader.fill_buf().map_err(|e| e.to_string())?;
        let mut input: Input = if opus::detect(head) {
            Box::new(Opus::new(reader, bytes, random_access)?)
        } else {
            let mut builder = Decoder::builder().with_data(reader);
            if let Some(len) = bytes {
                builder = builder.with_byte_len(len).with_seekable(random_access);
            }
            Box::new(builder.build().map_err(|e| e.to_string())?)
        };
        let position = Duration::try_from_secs_f64(seconds).map_err(|_| "Invalid position.")?;
        if !position.is_zero() {
            input.try_seek(position).map_err(|e| e.to_string())?;
        }
        Ok(Self {
            input,
            position: seconds,
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Settings {
    volume: f32,
    preamp: f32,
    bands: [f32; 10],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 1.,
            preamp: 0.,
            bands: [0.; 10],
        }
    }
}

struct Filter {
    b0: f64,
    b1: f64,
    b2: f64,
    a2: f64,
    delay: [[f64; 2]; 2],
}

struct Eq {
    gain: f32,
    filters: Vec<Filter>,
}

impl Eq {
    fn new(settings: Settings, rate: u32) -> Self {
        let filters = EQ_HZ
            .into_iter()
            .zip(settings.bands)
            .filter_map(|(center, gain)| {
                let (cos, num, den) = band(center, gain, rate.into())?;
                let a0 = 1. + den;
                Some(Filter {
                    b0: (1. + num) / a0,
                    b1: -2. * cos / a0,
                    b2: (1. - num) / a0,
                    a2: (1. - den) / a0,
                    delay: [[0.; 2]; 2],
                })
            })
            .collect();
        Self {
            gain: settings.volume * 10_f32.powf(settings.preamp / 20.),
            filters,
        }
    }

    fn process(&mut self, mut frame: Stereo) -> Stereo {
        for (channel, sample) in frame.iter_mut().enumerate() {
            let mut x = f64::from(*sample);
            for f in &mut self.filters {
                let [z1, z2] = &mut f.delay[channel];
                let y = f.b0 * x + *z1;
                *z1 = f.b1 * (x - y) + *z2;
                *z2 = f.b2 * x - f.a2 * y;
                x = y;
            }
            *sample = x as f32 * self.gain;
        }
        frame
    }
}

#[derive(Default)]
struct Clock {
    rendered: AtomicU64,
    peaks: [AtomicU32; 2],
    stop: AtomicBool,
    failed: AtomicBool,
    finished: AtomicBool,
    #[cfg(target_os = "linux")]
    recovering: AtomicBool,
    paused: AtomicBool,
    generation: AtomicU32,
    next: Mutex<Option<(u32, Input)>>,
    spectrum: Mutex<crate::spectrum::Capture>,
}

impl Clock {
    // A seek or pause during drain keeps the same output device alive.
    fn finish(&self, generation: u32) -> bool {
        let _pending = self.next.lock().unwrap();
        if self.generation.load(Relaxed) != generation
            || self.paused.load(Relaxed)
            || self.stop.load(Relaxed)
        {
            return false;
        }
        self.finished.store(true, Relaxed);
        true
    }

    fn toggle(&self) -> Option<bool> {
        let _pending = self.next.lock().unwrap();
        if self.finished.load(Relaxed) || self.failed.load(Relaxed) {
            return None;
        }
        Some(!self.paused.fetch_xor(true, Relaxed))
    }

    #[cfg(target_os = "linux")]
    // After an underrun ALSA can briefly report EIO while CPAL prepares the device.
    fn retry_backend(
        &self,
        kind: cpal::ErrorKind,
        since: &mut std::time::Instant,
        now: std::time::Instant,
    ) -> bool {
        if kind != cpal::ErrorKind::BackendError {
            return false;
        }
        if !self.recovering.swap(true, Relaxed) {
            *since = now;
        }
        now.duration_since(*since) < Duration::from_millis(250)
    }
}

// The device callback consumes ready frames and emits silence on underrun.
fn output<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut pcm: Consumer<(u32, Stereo)>,
    clock: Arc<Clock>,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = config.channels as usize;
    let errors = clock.clone();
    #[cfg(target_os = "linux")]
    let mut since = std::time::Instant::now();
    device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            #[cfg(target_os = "linux")]
            clock.recovering.store(false, Relaxed);
            out.fill(T::EQUILIBRIUM);
            if clock.paused.load(Relaxed) {
                return;
            }
            let current = clock.generation.load(Relaxed);
            let mut peaks = [0_f32; 2];
            let mut played = 0;
            let frames = std::iter::from_fn(|| pcm.pop().ok())
                .filter_map(|(id, frame)| (id == current).then_some(frame));
            for (samples, [l, r]) in out.chunks_exact_mut(channels).zip(frames) {
                if channels == 1 {
                    samples[0] = T::from_sample((l + r) * 0.5);
                } else {
                    samples[0] = T::from_sample(l);
                    samples[1] = T::from_sample(r);
                }
                peaks[0] = peaks[0].max(l.abs());
                peaks[1] = peaks[1].max(r.abs());
                played += 1;
            }
            if played > 0 && clock.generation.load(Relaxed) == current {
                clock.rendered.fetch_add(played, Relaxed);
                for (value, peak) in clock.peaks.iter().zip(peaks) {
                    value.fetch_max(peak.to_bits(), Relaxed);
                }
            }
        },
        move |error| {
            #[cfg(target_os = "linux")]
            if errors.retry_backend(error.kind(), &mut since, std::time::Instant::now()) {
                return;
            }
            if !matches!(
                error.kind(),
                cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied
            ) {
                errors.failed.store(true, Relaxed);
            }
        },
        None,
    )
}

struct Playback {
    worker: Option<JoinHandle<()>>,
    stream: Weak<cpal::Stream>,
    clock: Arc<Clock>,
    rate: u32,
}

fn stereo(input: Input, rate: u32) -> impl Iterator<Item = f32> {
    // Vorbis may start with an empty packet. UniformSourceIterator treats
    // that as EOF, so the converters read directly until the actual end.
    let channels = input.channels();
    let from = input.sample_rate();
    let samples = SampleRateConverter::new(input, from, rate.try_into().unwrap(), channels);
    ChannelCountConverter::new(samples, channels, 2.try_into().unwrap())
}

impl Playback {
    fn start(
        input: Input,
        controls: Arc<Mutex<Settings>>,
        paused: bool,
        on_finished: Option<OnFinished>,
    ) -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("No output device")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let rate = config.sample_rate();
        let capacity = (rate / 25) as usize; // 40 ms of stereo PCM
        let (mut tx, rx) = RingBuffer::new(capacity);
        let clock = Arc::new(Clock::default());
        let build = |format| {
            let cfg = config.config();
            let state = clock.clone();
            match format {
                SampleFormat::F32 => output::<f32>(&device, cfg, rx, state),
                SampleFormat::I16 => output::<i16>(&device, cfg, rx, state),
                SampleFormat::I24 => output::<cpal::I24>(&device, cfg, rx, state),
                SampleFormat::I32 => output::<i32>(&device, cfg, rx, state),
                SampleFormat::U16 => output::<u16>(&device, cfg, rx, state),
                SampleFormat::F64 => output::<f64>(&device, cfg, rx, state),
                _ => return Err(format!("Unsupported output format {format:?}")),
            }
            .map_err(|e| e.to_string())
        };
        let stream = Arc::new(build(config.sample_format())?);
        let handle = Arc::downgrade(&stream);
        let mut source = stereo(input, rate);
        let mut settings = *controls.lock().unwrap();
        let mut eq = Eq::new(settings, rate);
        let state = clock.clone();
        state.paused.store(paused, Relaxed);
        if !paused {
            stream.play().map_err(|e| e.to_string())?;
        }
        let worker = thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                let mut end = false;
                let mut generation = 0;
                while !state.stop.load(Relaxed) && !state.failed.load(Relaxed) {
                    if state.paused.load(Relaxed) {
                        thread::park();
                        continue;
                    }
                    if let Some((id, input)) = state.next.lock().unwrap().take() {
                        source = stereo(input, rate);
                        eq = Eq::new(settings, rate);
                        generation = id;
                        end = false;
                    }
                    let slots = tx.slots();
                    if end && slots == capacity {
                        // Drain the final device buffer before closing the stream.
                        thread::park_timeout(Duration::from_millis(40));
                        if state.finish(generation) {
                            break;
                        }
                        continue;
                    }
                    if end || slots < capacity / 8 {
                        thread::park_timeout(Duration::from_millis(5));
                        continue;
                    }
                    let next = *controls.lock().unwrap();
                    let mut previous = (next != settings).then(|| {
                        settings = next;
                        std::mem::replace(&mut eq, Eq::new(next, rate))
                    });
                    let mut capture = state
                        .spectrum
                        .try_lock()
                        .ok()
                        .filter(|c| c.pending(generation));
                    for i in 0..slots {
                        let (Some(left), Some(right)) = (source.next(), source.next()) else {
                            end = true;
                            break;
                        };
                        let input = [left, right].map(|s| if s.is_finite() { s } else { 0. });
                        let mut frame = eq.process(input);
                        if let Some(old) = &mut previous {
                            let mix = ((i + 1) as f32 / (rate as f32 * 0.005)).min(1.);
                            for (out, from) in frame.iter_mut().zip(old.process(input)) {
                                *out = from + mix * (*out - from);
                            }
                        }
                        let frame = frame.map(|s| s.clamp(-1., 1.));
                        tx.push((generation, frame)).unwrap();
                        if let Some(window) = &mut capture {
                            window.push(frame);
                        }
                    }
                    drop(capture);
                    thread::park_timeout(Duration::from_millis(10));
                }
                drop(stream);
                if !state.stop.load(Relaxed)
                    && let Some(notify) = on_finished
                {
                    notify();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            worker: Some(worker),
            stream: handle,
            clock,
            rate,
        })
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.clock.stop.store(true, Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
pub struct Player {
    path: Option<PathBuf>,
    output: Option<Playback>,
    settings: Arc<Mutex<Settings>>,
    on_finished: Option<OnFinished>,
    offset: f64,
    duration: Option<f64>,
    rate: u32,
}

fn decode(path: &Path, seconds: f64) -> Result<Prepared, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    Prepared::from_reader(file, Some(len), true, seconds)
}

impl Player {
    /// Set before opening a track. The decoder worker may only enqueue a wakeup.
    pub fn on_finished(&mut self, notify: impl Fn() + Send + Sync + 'static) {
        self.on_finished = Some(Arc::new(notify));
    }

    /// Start at the beginning if the file cannot seek to the requested position.
    pub fn open(&mut self, path: &Path, seconds: f64) -> Result<(), String> {
        let input = match decode(path, seconds) {
            Err(_) if seconds > 0. => decode(path, 0.)?,
            result => result?,
        };
        self.start(input, false)?;
        self.path = Some(path.to_owned());
        Ok(())
    }

    pub fn start(&mut self, prepared: Prepared, paused: bool) -> Result<(), String> {
        let duration = prepared.input.total_duration().map(|d| d.as_secs_f64());
        let rate = prepared.input.sample_rate().get();
        self.stop();
        self.output = Some(Playback::start(
            prepared.input,
            self.settings.clone(),
            paused,
            self.on_finished.clone(),
        )?);
        self.offset = prepared.position;
        self.duration = duration;
        self.rate = rate;
        Ok(())
    }

    fn play_at(&mut self, seconds: f64) -> Result<(), String> {
        let input = decode(self.path.as_ref().ok_or("No file")?, seconds)?.input;
        if let Some(p) = &self.output {
            let mut next = p.clock.next.lock().unwrap();
            if !self.finished() {
                // Seeking invalidates buffered frames but keeps the device open.
                let id = p.clock.generation.fetch_add(1, Relaxed).wrapping_add(1);
                p.clock.rendered.store(0, Relaxed);
                for peak in &p.clock.peaks {
                    peak.store(0, Relaxed);
                }
                *next = Some((id, input));
                p.worker.as_ref().unwrap().thread().unpark();
                self.offset = seconds;
                return Ok(());
            }
        }
        self.output = Some(Playback::start(
            input,
            self.settings.clone(),
            false,
            self.on_finished.clone(),
        )?);
        self.offset = seconds;
        Ok(())
    }

    pub fn toggle(&mut self) -> Result<(), String> {
        if let Some(p) = &self.output
            && let Some(stream) = p.stream.upgrade()
            && let Some(pause) = p.clock.toggle()
        {
            let result = if pause { stream.pause() } else { stream.play() };
            if result.is_ok() {
                p.worker.as_ref().unwrap().thread().unpark();
                return Ok(());
            }
            // Release ALSA devices that cannot pause.
            self.offset = self.position();
            self.output = None;
            if pause {
                return Ok(());
            }
        }
        self.play_at(if self.completed() {
            0.
        } else {
            self.position()
        })
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        if !seconds.is_finite() || self.path.is_none() {
            return Err("Invalid playback position.".into());
        }
        let seconds = seconds.clamp(0., self.duration.unwrap_or(f64::INFINITY));
        if self.output.is_some() && !self.finished() && Some(seconds) != self.duration {
            self.play_at(seconds)?;
        } else {
            self.output = None;
            self.offset = seconds;
        }
        Ok(())
    }

    pub fn set_volume(&mut self, volume: f32) {
        if volume.is_finite() {
            self.settings.lock().unwrap().volume = volume.clamp(0., 1.);
        }
    }

    pub fn set_eq(&mut self, bands: [f32; 10], preamp: f32) {
        if preamp.is_finite() && bands.iter().all(|n| n.is_finite()) {
            let mut settings = self.settings.lock().unwrap();
            settings.bands = bands.map(|n| n.clamp(-12., 12.));
            settings.preamp = preamp.clamp(-24., 12.);
        }
    }

    pub fn stop(&mut self) {
        self.output = None;
        self.path = None;
        self.offset = 0.;
        self.duration = None;
        self.rate = 0;
    }

    pub fn position(&self) -> f64 {
        let frames = self.output.as_ref().map_or(0., |p| {
            p.clock.rendered.load(Relaxed) as f64 / f64::from(p.rate)
        });
        (self.offset + frames).min(self.duration.unwrap_or(f64::INFINITY))
    }

    pub fn duration(&self) -> Option<f64> {
        self.duration
    }

    pub fn playing(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|p| !p.clock.paused.load(Relaxed))
            && !self.finished()
    }

    pub fn device_failed(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|p| p.clock.failed.load(Relaxed))
    }

    pub fn finished(&self) -> bool {
        match &self.output {
            Some(p) => {
                p.clock.finished.load(Relaxed)
                    || p.clock.failed.load(Relaxed)
                    || p.worker.as_ref().unwrap().is_finished()
            }
            None => self.duration == Some(self.offset),
        }
    }

    /// Played to the end, not cut short by a lost device.
    pub fn completed(&self) -> bool {
        self.finished() && !self.device_failed()
    }

    /// Linear stereo peaks since the last read.
    pub fn peaks(&self) -> Stereo {
        if let Some(p) = &self.output
            && self.playing()
        {
            p.clock
                .peaks
                .each_ref()
                .map(|peak| f32::from_bits(peak.swap(0, Relaxed)))
        } else {
            [0.; 2]
        }
    }

    /// Pull one window only while visible. The device callback never runs the FFT.
    pub fn spectrum(&self) -> Option<Vec<f32>> {
        let clock = &self.output.as_ref()?.clock;
        if !self.playing() {
            return None;
        }
        let samples = clock
            .spectrum
            .try_lock()
            .ok()?
            .request(clock.generation.load(Relaxed))?;
        Some(crate::spectrum::bands(samples))
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// After resampling, the EQ runs at the output device rate.
    pub fn output_rate(&self) -> Option<u32> {
        self.output.as_ref().map(|p| p.rate)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn transient_backend_errors_recover_but_disconnects_stop() {
        use cpal::ErrorKind::{BackendError, DeviceNotAvailable};
        let clock = Clock::default();
        let start = std::time::Instant::now();
        let mut since = start;
        let later = start + Duration::from_millis(250);
        assert!(clock.retry_backend(BackendError, &mut since, start));
        assert!(!clock.retry_backend(BackendError, &mut since, later));
        clock.recovering.store(false, Relaxed);
        assert!(clock.retry_backend(BackendError, &mut since, later));
        assert!(!clock.retry_backend(DeviceNotAvailable, &mut since, later));
    }

    use super::*;
    use std::f64::consts::TAU;

    #[test]
    fn drain_respects_pause_seek_and_stop() {
        let clock = Clock::default();
        assert_eq!(clock.toggle(), Some(true));
        assert!(!clock.finish(0));
        assert_eq!(clock.toggle(), Some(false));
        clock.generation.store(1, Relaxed);
        assert!(!clock.finish(0));
        assert!(!clock.finished.load(Relaxed));
        assert!(clock.finish(1));
        assert!(clock.finished.load(Relaxed));
        assert_eq!(clock.toggle(), None);

        let stopped = Clock::default();
        stopped.stop.store(true, Relaxed);
        assert!(!stopped.finish(0));
        assert!(!stopped.finished.load(Relaxed));
        assert!(!stopped.failed.load(Relaxed));
    }

    #[test]
    fn lost_device_keeps_the_position() {
        let clock = Arc::new(Clock::default());
        let player = Player {
            output: Some(Playback {
                worker: Some(thread::spawn(|| ())),
                stream: Weak::new(),
                clock: clock.clone(),
                rate: 48000,
            }),
            offset: 60.,
            duration: Some(90.),
            ..Player::default()
        };
        clock.rendered.store(48000, Relaxed);
        clock.failed.store(true, Relaxed);
        assert!(player.finished() && !player.completed());
        assert_eq!(player.position(), 61.);
        clock.failed.store(false, Relaxed);
        clock.finished.store(true, Relaxed);
        assert!(player.completed());
    }

    #[test]
    fn vorbis_starts_after_empty_first_packet() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/tone.ogg");
        let samples: Vec<_> = stereo(decode(&path, 0.).unwrap().input, 48_000)
            .take(960)
            .collect();
        assert_eq!(samples.len(), 960);
        assert!(samples.iter().any(|sample| sample.abs() > 0.01));
        assert!(samples.as_chunks::<2>().0.iter().all(|[l, r]| l == r));
    }

    #[test]
    fn streaming_vorbis_without_content_length() {
        let bytes = include_bytes!("../tests/data/tone.ogg");
        let decoder = Prepared::from_reader(std::io::Cursor::new(bytes), None, false, 0.).unwrap();
        assert_eq!(stereo(decoder.input, 48_000).take(960).count(), 960);
    }

    #[test]
    fn cached_track_decodes_and_seeks_after_restart_without_contacting_server() {
        let bytes = include_bytes!("../tests/data/tone.ogg");
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let len = bytes.len() as u64;
        cache.configure(len, true).unwrap();
        let (first, _, _) = Prepared::cached(&cache, "server", "a", 0., || {
            Ok((
                Some(len),
                true,
                "audio/ogg".into(),
                std::io::Cursor::new(bytes),
            ))
        })
        .unwrap();
        let samples: Vec<_> = first.input.collect();
        assert!(!samples.is_empty());
        assert_eq!(cache.usage().audio, len);
        drop(cache);
        let cache = Cache::open(dir.path()).unwrap();
        for position in [0., 0.01] {
            let (cached, mime, seekable) =
                Prepared::cached::<File>(&cache, "server", "a", position, || {
                    panic!("Network access")
                })
                .unwrap();
            assert!(seekable);
            assert_eq!(mime, "audio/ogg");
            let replay: Vec<_> = cached.input.collect();
            if position == 0. {
                assert_eq!(samples, replay);
            } else {
                assert!(!replay.is_empty() && replay.len() < samples.len());
            }
        }
    }

    #[test]
    fn every_listed_format_decodes_and_seeks() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
        for name in [
            "tone.aiff",
            "tone.caf",
            "tone.mka",
            "tone.mp2",
            "tone.opus",
            "tone-opus.mka",
        ] {
            let read = |seconds| {
                let input = decode(&data.join(name), seconds)
                    .unwrap_or_else(|e| panic!("{name}: {e}"))
                    .input;
                let rate = f64::from(input.sample_rate().get() * u32::from(input.channels().get()));
                let samples: Vec<_> = input.collect();
                assert!(samples.iter().any(|s| s.abs() > 0.05), "{name}");
                samples.len() as f64 / rate
            };
            let full = read(0.);
            assert!((full - 0.5).abs() < 0.08, "{name} {full}");
            // Matroska seeks to the start of a FLAC block.
            let rest = read(0.3);
            assert!((full - rest - 0.3).abs() < 0.1, "{name} {full} {rest}");
        }
    }

    #[test]
    fn opus_seek_matches_continuous_playback_and_streams_without_a_length() {
        let bytes = include_bytes!("../tests/data/sweep.opus");
        let open = |length, seconds| {
            Prepared::from_reader(std::io::Cursor::new(bytes), length, true, seconds)
                .unwrap()
                .input
        };
        let input = open(Some(bytes.len() as u64), 0.);
        let length = input.total_duration().unwrap().as_secs_f64();
        assert!((length - 2.5).abs() < 0.001, "{length}");
        let all: Vec<_> = input.collect();
        assert_eq!(all.len(), 240_000);
        // Without a length the padding after the last packet stays.
        assert!(open(None, 0.).count() >= all.len());
        let late: Vec<_> = open(Some(bytes.len() as u64), 1.7).collect();
        assert_eq!(late.len(), 76_800);
        // The decoder settles within the first 300 ms.
        let settled = &late[28_800..];
        let same = &all[all.len() - settled.len()..];
        let close = settled.iter().zip(same).all(|(a, b)| (a - b).abs() < 1e-3);
        assert!(close);
    }

    #[test]
    fn idle_and_invalid_input_need_no_output_device() {
        let mut player = Player::default();
        assert!(player.toggle().is_err());
        assert!(player.seek(f64::NAN).is_err());
        assert!(player.open(Path::new(""), 0.).is_err());
        assert!(!player.playing() && !player.finished());
        assert_eq!(player.duration(), None);
        assert_eq!(player.position(), 0.);
        assert_eq!(player.output_rate(), None);
        assert_eq!(player.peaks(), [0.; 2]);
    }

    #[test]
    fn neutral_bypass_preamp_and_volume() {
        let mut settings = Settings::default();
        let mut eq = Eq::new(settings, 48_000);
        assert!(eq.filters.is_empty());
        assert_eq!(eq.process([0.3, -0.75]), [0.3, -0.75]);
        settings.preamp = -24.;
        settings.volume = 0.5;
        let mut eq = Eq::new(settings, 48_000);
        assert!((eq.process([1., 0.])[0] - 0.03154787).abs() < 1e-6);
    }

    #[test]
    fn each_band_matches_the_plot_without_crosstalk() {
        for (index, hz) in EQ_HZ.into_iter().enumerate() {
            let mut settings = Settings::default();
            settings.bands[index] = if index % 2 == 0 { 6. } else { -6. };
            let mut eq = Eq::new(settings, 48_000);
            let (mut input, mut output) = (0., 0.);
            for i in 0..24_000 {
                let x = (TAU * hz * f64::from(i) / 48_000.).sin() as f32 * 0.2;
                let [left, right] = eq.process([x, 0.]);
                assert_eq!(right, 0.);
                if i >= 12_000 {
                    input += f64::from(x).powi(2);
                    output += f64::from(left).powi(2);
                }
            }
            let measured = 10. * (output / input).log10();
            assert!((measured - crate::response_db(&settings.bands, hz, 48_000.)).abs() < 0.01);
        }
    }
}
