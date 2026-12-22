use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{
    headphones::{Biquad, Correction, Crossfeed},
    speed::Stretch,
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use ferrodeck_cache::Cache;
use rodio::conversions::{ChannelCountConverter, SampleRateConverter};
use rodio::{Decoder, Source};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::cue;
use crate::mp4;
use crate::opus::{self, Opus};
use crate::{EQ_HZ, band};

pub(crate) type Stereo = [f32; 2];
type OnFinished = Arc<dyn Fn() + Send + Sync>;
pub(crate) trait Media: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> Media for T {}
type Input = Box<dyn Source + Send>;

/// Opening and seeking can block. Wait for device approval before playback.
pub struct Prepared {
    input: Input,
    position: f64,
    /// Known from elsewhere, because the data does not tell.
    length: Option<f64>,
    gain: f32,
    speed: f64,
}

/// Loudness correction in linear form. The peak keeps a boost from clipping.
pub fn loudness(gain_db: f32, peak: Option<f32>) -> f32 {
    if !gain_db.is_finite() {
        return 1.;
    }
    let gain = 10_f32.powf(gain_db.clamp(-24., 24.) / 20.);
    let peak = peak.filter(|p| p.is_finite() && *p > 0.).unwrap_or(1.);
    gain.min((1. / peak).max(gain.min(1.)))
}

impl Prepared {
    /// Applies only to this track, also when it follows another one without a gap.
    pub fn with_gain(mut self, gain: f32) -> Self {
        self.gain = gain;
        self
    }

    /// Faster or slower at the same pitch. Also only for this track.
    fn with_speed(mut self, speed: f64) -> Self {
        self.speed = if speed.is_finite() {
            speed.clamp(0.5, 3.)
        } else {
            1.
        };
        self
    }

    pub fn duration(&self) -> Option<f64> {
        (self.length).or_else(|| self.input.total_duration().map(|d| d.as_secs_f64()))
    }

    pub fn sample_rate(&self) -> u32 {
        self.input.sample_rate().get()
    }

    pub(crate) fn samples(self) -> impl Iterator<Item = f32> {
        self.input
    }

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
        let input = Self::build(reader, length, ranges, seconds, false).inspect_err(|_| {
            if seconds == 0. {
                let _ = cache.remove_audio(scope, id);
            }
        })?;
        Ok((input, mime, length.is_some()))
    }

    /// Play a version that the server makes while it sends it. Such a stream cannot jump, so
    /// `open` gets the second where it should start. The length is known from elsewhere.
    pub fn reduced<R: Read + Seek + Send + Sync + 'static>(
        cache: &Cache,
        scope: &str,
        id: &str,
        seconds: f64,
        length: f64,
        open: impl FnOnce(f64) -> Result<(Option<u64>, bool, String, R), String>,
    ) -> Result<(Self, String, bool), String> {
        let start = seconds.floor();
        if start == 0. || cache.audio(scope, id).is_some() {
            let (mut input, mime, _) = Self::cached(cache, scope, id, seconds, || open(0.))?;
            input.length = input.duration().or(Some(length));
            return Ok((input, mime, true));
        }
        let (bytes, ranges, mime, source) = open(start)?;
        let mut input = Self::build(source, bytes, ranges, 0., false)?;
        input.position = start;
        input.length = Some(length);
        Ok((input, mime, true))
    }

    pub fn from_reader(
        reader: impl Read + Seek + Send + Sync + 'static,
        bytes: Option<u64>,
        random_access: bool,
        seconds: f64,
    ) -> Result<Self, String> {
        Self::build(reader, bytes, random_access, seconds, true)
    }

    /// Every jump costs a request unless the whole file is `local`.
    fn build(
        reader: impl Read + Seek + Send + Sync + 'static,
        bytes: Option<u64>,
        random_access: bool,
        seconds: f64,
        local: bool,
    ) -> Result<Self, String> {
        let reader: Box<dyn Media> = Box::new(reader);
        let mut reader = BufReader::new(reader);
        let head = reader.fill_buf().map_err(|e| e.to_string())?;
        let opus = opus::detect(head);
        let mut input: Input = if opus {
            Box::new(Opus::new(reader, bytes, random_access)?)
        } else {
            let mp4 = random_access && head.get(4..8) == Some(b"ftyp");
            let range = if mp4 {
                mp4::range(&mut reader, local)
            } else {
                None
            };
            let mut builder = Decoder::builder().with_data(reader);
            if let Some(len) = bytes {
                builder = builder.with_byte_len(len).with_seekable(random_access);
            }
            let decoder = builder.build().map_err(|e| e.to_string())?;
            match range {
                Some(range) => Box::new(mp4::Trimmed::new(decoder, range)),
                None => Box::new(decoder),
            }
        };
        let position = Duration::try_from_secs_f64(seconds).map_err(|_| "Invalid position.")?;
        if !position.is_zero() {
            // The other decoders round down. Half a frame more leads to the nearest one.
            let half = if opus { 0. } else { 0.5 };
            let half = Duration::from_secs_f64(half / f64::from(input.sample_rate().get()));
            (input.try_seek(position + half)).map_err(|e| e.to_string())?;
        }
        Ok(Self {
            input,
            position: seconds,
            length: None,
            gain: 1.,
            speed: 1.,
        })
    }
}

#[derive(Clone, PartialEq)]
struct Settings {
    volume: f32,
    preamp: f32,
    bands: [f32; 10],
    correction: Option<Arc<Correction>>,
    crossfeed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 1.,
            preamp: 0.,
            bands: [0.; 10],
            correction: None,
            crossfeed: false,
        }
    }
}

struct Eq {
    gain: f32,
    filters: Vec<Biquad>,
    crossfeed: Option<Crossfeed>,
}

impl Eq {
    fn new(settings: &Settings, rate: u32) -> Self {
        let correction = settings.correction.as_deref();
        let bands = EQ_HZ.into_iter().zip(settings.bands);
        let filters = bands
            .filter_map(|(center, gain)| {
                let (cos, num, den) = band(center, gain, rate.into())?;
                Some(Biquad::new(
                    [1. + num, -2. * cos, 1. - num],
                    [1. + den, -2. * cos, 1. - den],
                ))
            })
            .chain(correction.into_iter().flat_map(|c| c.filters(rate.into())))
            .collect();
        Self {
            gain: settings.volume
                * 10_f32.powf(settings.preamp / 20.)
                * correction.map_or(1., Correction::gain),
            filters,
            crossfeed: settings.crossfeed.then(|| Crossfeed::new(rate.into())),
        }
    }

    fn process(&mut self, mut frame: Stereo) -> Stereo {
        for (channel, sample) in frame.iter_mut().enumerate() {
            let x = f64::from(*sample);
            *sample = (self.filters.iter_mut()).fold(x, |x, f| f.process(channel, x)) as f32;
        }
        if let Some(crossfeed) = &mut self.crossfeed {
            frame = crossfeed.process(frame);
        }
        frame.map(|sample| sample * self.gain)
    }
}

/// The track after the current one, opened in advance.
struct Follow {
    voice: Voice,
    /// Seconds of overlap with the end of the current track.
    fade: f32,
    // A broken connection must not pass for the end of the current track.
    ready: Box<dyn Fn() -> bool + Send>,
}

#[derive(Default)]
struct Pending {
    seek: Option<(u32, Voice)>,
    follow: Option<Follow>,
    gain: Option<f32>,
    /// Frames of this generation before the following track. Set once it has been decoded.
    boundary: Option<u64>,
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
    pending: Mutex<Pending>,
    spectrum: Mutex<crate::spectrum::Capture>,
}

impl Clock {
    // A seek or pause during drain keeps the same output device alive.
    fn finish(&self, generation: u32) -> bool {
        let _pending = self.pending.lock().unwrap();
        if self.generation.load(Relaxed) != generation
            || self.paused.load(Relaxed)
            || self.stop.load(Relaxed)
        {
            return false;
        }
        self.finished.store(true, Relaxed);
        true
    }

    /// Hand over the following track. The previous change must have been noticed first.
    fn follow(&self, generation: u32, pushed: u64) -> Option<Voice> {
        let mut pending = self.pending.lock().unwrap();
        if self.generation.load(Relaxed) != generation || pending.boundary.is_some() {
            return None;
        }
        let next = pending.follow.take_if(|f| (f.ready)())?;
        pending.boundary = Some(pushed);
        Some(next.voice)
    }

    fn crossed(&self) -> bool {
        let boundary = self.pending.lock().unwrap().boundary;
        boundary.is_some_and(|b| self.rendered.load(Relaxed) >= b)
    }

    fn toggle(&self) -> Option<bool> {
        let _pending = self.pending.lock().unwrap();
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
    stream: Weak<Stream>,
    clock: Arc<Clock>,
    rate: u32,
}

type Samples = ChannelCountConverter<SampleRateConverter<Input>>;

fn stereo(input: Input, rate: u32) -> Samples {
    // Vorbis may start with an empty packet. UniformSourceIterator treats
    // that as EOF, so the converters read directly until the actual end.
    let channels = input.channels();
    let from = input.sample_rate();
    let samples = SampleRateConverter::new(input, from, rate.try_into().unwrap(), channels);
    ChannelCountConverter::new(samples, channels, 2.try_into().unwrap())
}

/// One track at the output rate.
struct Voice {
    samples: Samples,
    gain: f32,
    target: f32,
    /// Frames until the announced end.
    left: Option<u64>,
    stretch: Option<Stretch>,
}

impl Voice {
    fn new(prepared: Prepared, rate: u32) -> Self {
        let left = prepared
            .duration()
            .map(|d| (d - prepared.position).max(0.) / prepared.speed)
            .map(|d| (d * f64::from(rate)) as u64);
        Self {
            samples: stereo(prepared.input, rate),
            gain: prepared.gain,
            target: prepared.gain,
            left,
            stretch: (prepared.speed != 1.).then(|| Stretch::new(prepared.speed, rate)),
        }
    }

    fn frame(&mut self) -> Option<Stereo> {
        let samples = &mut self.samples;
        let mut next = || Some([samples.next()?, samples.next()?]);
        let frame = match &mut self.stretch {
            Some(stretch) => stretch.next(next)?,
            None => next()?,
        };
        self.left = self.left.map(|n| n.saturating_sub(1));
        // Approach a changed gain within a few milliseconds.
        self.gain += (self.target - self.gain) * 0.005;
        Some(frame.map(|s| if s.is_finite() { s * self.gain } else { 0. }))
    }
}

/// Turns the current and the following track into one stream of frames.
struct Feed {
    voice: Voice,
    // The end of the previous track during a crossfade, with its remaining and total frames.
    fading: Option<(Voice, u32, u32)>,
    rate: u32,
    generation: u32,
    pushed: u64,
}

impl Feed {
    fn new(voice: Voice, rate: u32) -> Self {
        Self {
            voice,
            fading: None,
            rate,
            generation: 0,
            pushed: 0,
        }
    }

    fn seek(&mut self, generation: u32, voice: Voice) {
        *self = Self {
            generation,
            ..Self::new(voice, self.rate)
        };
    }

    fn change(&mut self, clock: &Clock) -> Option<Voice> {
        let next = clock.follow(self.generation, self.pushed)?;
        Some(std::mem::replace(&mut self.voice, next))
    }

    /// Called once per block, so a fade starts at most 40 ms late.
    fn start_fade(&mut self, clock: &Clock) {
        let Some(left) = self.voice.left.filter(|_| self.fading.is_none()) else {
            return;
        };
        let fade = {
            let pending = clock.pending.lock().unwrap();
            pending.follow.as_ref().map_or(0., |f| f.fade)
        };
        if left > 0
            && left <= (fade * self.rate as f32) as u64
            && let Some(old) = self.change(clock)
        {
            self.fading = Some((old, left as u32, left as u32));
        }
    }

    fn frame(&mut self, clock: &Clock) -> Option<Stereo> {
        let mut frame = match self.voice.frame() {
            Some(frame) => frame,
            None => {
                self.change(clock)?;
                self.voice.frame()?
            }
        };
        if let Some((old, left, total)) = &mut self.fading {
            // Equal power keeps the level steady between unrelated tracks.
            let (rise, fall) = {
                let share = 1. - *left as f32 / *total as f32;
                (share * std::f32::consts::FRAC_PI_2).sin_cos()
            };
            *left -= 1;
            if let Some(end) = old.frame().filter(|_| *left > 0) {
                for (out, end) in frame.iter_mut().zip(end) {
                    *out = *out * rise + end * fall;
                }
            } else {
                self.fading = None;
            }
        }
        self.pushed += 1;
        Some(frame)
    }
}

/// An output device. The ID stays the same between launches.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

/// The host for the system default, or the one a chosen device belongs to.
fn host(id: Option<cpal::HostId>) -> Option<cpal::Host> {
    // PulseAudio and PipeWire hold the names of the outputs. The default stays with ALSA.
    #[cfg(target_os = "linux")]
    let id = id.or(Some(cpal::HostId::Alsa));
    match id {
        Some(id) => cpal::host_from_id(id).ok(),
        None => Some(cpal::default_host()),
    }
}

pub fn devices() -> Vec<Device> {
    #[cfg(target_os = "linux")]
    if let Some(host) = host(Some(cpal::HostId::PulseAudio)) {
        let mut devices = list(&host);
        if !devices.is_empty() {
            // The cards themselves, without a sound server that mixes and converts.
            let cards = self::host(None).as_ref().map(list).unwrap_or_default();
            devices.extend(cards.into_iter().map(|card| Device {
                name: format!("{} (ALSA)", card.name),
                ..card
            }));
            return devices;
        }
    }
    host(None).as_ref().map(list).unwrap_or_default()
}

fn list(host: &cpal::Host) -> Vec<Device> {
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|device| {
            let id = device.id().ok()?.to_string();
            // ALSA lists every plugin. Keep the cards by name, with format conversion.
            if id.starts_with("alsa:") {
                let card = id.split_once("plughw:CARD=")?.1;
                if card.starts_with(|c: char| c.is_ascii_digit()) {
                    return None;
                }
            }
            let name = device.description().ok()?.name().to_owned();
            Some(Device { id, name })
        })
        .collect()
}

fn find_device(id: Option<&str>) -> Option<cpal::Device> {
    // An unplugged device falls back to the system default.
    id.and_then(|id| {
        let id: cpal::DeviceId = id.parse().ok()?;
        host(Some(id.host()))?.device_by_id(&id)
    })
    .or_else(|| host(None)?.default_output_device())
}

/// A speaker in the network. It gets the finished sound instead of a device here.
pub trait Speaker: Send + Sync {
    /// Play this program in place of the last one. Must not block.
    fn play(&self, program: Program);
    /// Drop what the speaker has already received.
    fn stop(&self);
}

/// The sound for a speaker, which takes it a little ahead of time.
pub struct Program {
    pcm: Consumer<(u32, Stereo)>,
    clock: Arc<Clock>,
    pulled: u64,
    started: Option<Instant>,
}

impl Program {
    pub const RATE: u32 = 48_000;

    /// Returns how many frames were ready, or nothing after the end.
    pub fn read(&mut self, out: &mut [[i16; 2]]) -> Option<usize> {
        let clock = &self.clock;
        if clock.stop.load(Relaxed) || clock.finished.load(Relaxed) || clock.failed.load(Relaxed) {
            return None;
        }
        let ready = self.pcm.slots().min(out.len());
        let mut peaks = [0f32; 2];
        for out in &mut out[..ready] {
            let (_, frame) = self.pcm.pop().ok()?;
            for ((out, peak), sample) in out.iter_mut().zip(&mut peaks).zip(frame) {
                *out = (sample * 32768.) as i16;
                *peak = peak.max(sample.abs());
            }
        }
        for (shared, peak) in clock.peaks.iter().zip(peaks) {
            shared.fetch_max(peak.to_bits(), Relaxed);
        }
        self.pulled += ready as u64;
        // The speaker plays in real time, whatever it has received.
        if ready > 0 {
            self.started.get_or_insert_with(Instant::now);
        }
        let played = (self.played() * f64::from(Self::RATE)) as u64;
        if played > self.pulled {
            // It had nothing left and goes on with what comes next.
            let sent = self.pulled as f64 / f64::from(Self::RATE);
            self.started = Instant::now().checked_sub(Duration::from_secs_f64(sent));
        }
        clock.rendered.store(self.pulled.min(played), Relaxed);
        Some(ready)
    }

    fn played(&self) -> f64 {
        self.started.map_or(0., |s| s.elapsed().as_secs_f64())
    }

    /// Seconds of sound that the speaker holds.
    pub fn ahead(&self) -> f64 {
        (self.pulled as f64 / f64::from(Self::RATE) - self.played()).max(0.)
    }

    /// The speaker is gone.
    pub fn fail(&self) {
        self.clock.failed.store(true, Relaxed);
    }
}

enum Stream {
    Device(cpal::Stream),
    Network {
        speaker: Arc<dyn Speaker>,
        program: Mutex<Option<Program>>,
        clock: Arc<Clock>,
    },
}

impl Stream {
    fn play(&self) -> Result<(), String> {
        match self {
            Self::Device(stream) => stream.play().map_err(|e| e.to_string()),
            Self::Network {
                speaker, program, ..
            } => {
                if let Some(program) = program.lock().unwrap().take() {
                    speaker.play(program);
                }
                Ok(())
            }
        }
    }

    fn pause(&self) -> Result<(), String> {
        match self {
            Self::Device(stream) => stream.pause().map_err(|e| e.to_string()),
            // It would play on what it has. Start again from the same position instead.
            Self::Network { .. } => Err("Unsupported".into()),
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Self::Network { speaker, clock, .. } = self
            && !clock.finished.load(Relaxed)
        {
            speaker.stop();
        }
    }
}

/// Whole samples of 24 bits fit into all of these except the last one.
fn at_rate(device: &cpal::Device, rate: u32) -> Option<cpal::SupportedStreamConfig> {
    const FORMATS: [SampleFormat; 4] = [
        SampleFormat::I32,
        SampleFormat::F32,
        SampleFormat::I24,
        SampleFormat::I16,
    ];
    let all: Vec<_> = device.supported_output_configs().ok()?.collect();
    FORMATS.into_iter().find_map(|format| {
        all.iter()
            .filter(|c| c.channels() == 2 && c.sample_format() == format)
            .find_map(|c| c.try_with_sample_rate(rate))
    })
}

type Opened = (Stream, Producer<(u32, Stereo)>, u32, usize);

impl Playback {
    /// Opens at the wanted rate if the device has it, or else at its own.
    fn open(device: Option<&str>, want: Option<u32>, clock: &Arc<Clock>) -> Result<Opened, String> {
        let device = find_device(device).ok_or("No output device")?;
        let config = match want.and_then(|rate| at_rate(&device, rate)) {
            Some(config) => config,
            None => device.default_output_config().map_err(|e| e.to_string())?,
        };
        let rate = config.sample_rate();
        let capacity = (rate / 25) as usize; // 40 ms of stereo PCM
        let (tx, rx) = RingBuffer::new(capacity);
        let build = |format| {
            #[allow(unused_mut)]
            let mut cfg = config.config();
            // PulseAudio would collect seconds of sound by itself.
            #[cfg(target_os = "linux")]
            if (device.id()).is_ok_and(|id| id.host() == cpal::HostId::PulseAudio) {
                cfg.buffer_size = cpal::BufferSize::Fixed(rate / 50);
            }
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
        let stream = Stream::Device(build(config.sample_format())?);
        Ok((stream, tx, rate, capacity))
    }

    fn start(
        prepared: Prepared,
        device: Option<&str>,
        exact: bool,
        speaker: Option<Arc<dyn Speaker>>,
        controls: Arc<Mutex<Settings>>,
        paused: bool,
        on_finished: Option<OnFinished>,
    ) -> Result<Self, String> {
        let clock = Arc::new(Clock::default());
        let network = speaker.is_some();
        let (stream, tx, rate, capacity) = match speaker {
            Some(speaker) => {
                let capacity = (Program::RATE / 4) as usize;
                let (tx, pcm) = RingBuffer::new(capacity);
                let program = Program {
                    pcm,
                    clock: clock.clone(),
                    pulled: 0,
                    started: None,
                };
                let stream = Stream::Network {
                    speaker,
                    program: Mutex::new(Some(program)),
                    clock: clock.clone(),
                };
                (stream, tx, Program::RATE, capacity)
            }
            None => Self::open(
                device,
                exact.then(|| prepared.input.sample_rate().get()),
                &clock,
            )?,
        };
        let mut tx = tx;
        let stream = Arc::new(stream);
        let handle = Arc::downgrade(&stream);
        let mut feed = Feed::new(Voice::new(prepared, rate), rate);
        let mut settings = controls.lock().unwrap().clone();
        let mut eq = Eq::new(&settings, rate);
        let state = clock.clone();
        state.paused.store(paused, Relaxed);
        if !paused {
            stream.play()?;
        }
        let worker = thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                let mut end = false;
                let mut noticed = false;
                while !state.stop.load(Relaxed) && !state.failed.load(Relaxed) {
                    if state.paused.load(Relaxed) {
                        thread::park();
                        continue;
                    }
                    let (seek, gain) = {
                        let mut pending = state.pending.lock().unwrap();
                        (pending.seek.take(), pending.gain.take())
                    };
                    if let Some(gain) = gain {
                        feed.voice.target = gain;
                    }
                    if let Some((id, voice)) = seek {
                        feed.seek(id, voice);
                        eq = Eq::new(&settings, rate);
                        end = false;
                    }
                    let crossed = state.crossed();
                    if crossed
                        && !noticed
                        && let Some(notify) = &on_finished
                    {
                        notify();
                    }
                    noticed = crossed;
                    // The next track may arrive while the last frames are playing.
                    if end && feed.change(&state).is_some() {
                        end = false;
                    }
                    let slots = tx.slots();
                    if end && slots == capacity {
                        // Drain the final device buffer before closing the stream.
                        thread::park_timeout(Duration::from_millis(40));
                        if network && state.rendered.load(Relaxed) < feed.pushed {
                            continue;
                        }
                        if state.finish(feed.generation) {
                            break;
                        }
                        continue;
                    }
                    if end || slots < capacity / 8 {
                        thread::park_timeout(Duration::from_millis(5));
                        continue;
                    }
                    let next = controls.lock().unwrap().clone();
                    let mut previous = (next != settings).then(|| {
                        settings = next;
                        std::mem::replace(&mut eq, Eq::new(&settings, rate))
                    });
                    let generation = feed.generation;
                    let mut capture =
                        Some(state.spectrum.lock().unwrap()).filter(|c| c.pending(generation));
                    feed.start_fade(&state);
                    for i in 0..slots {
                        let Some(input) = feed.frame(&state) else {
                            end = true;
                            break;
                        };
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

struct Current {
    path: Option<PathBuf>,
    offset: f64,
    duration: Option<f64>,
    rate: u32,
    gain: f32,
    speed: f64,
}

impl Default for Current {
    fn default() -> Self {
        Self {
            path: None,
            offset: 0.,
            duration: None,
            rate: 0,
            gain: 0.,
            speed: 1.,
        }
    }
}

impl Current {
    fn new(prepared: &Prepared, path: Option<PathBuf>) -> Self {
        Self {
            path,
            offset: prepared.position,
            duration: prepared.duration(),
            rate: prepared.input.sample_rate().get(),
            gain: prepared.gain,
            speed: prepared.speed,
        }
    }
}

#[derive(Default)]
pub struct Player {
    output: Option<Playback>,
    settings: Arc<Mutex<Settings>>,
    on_finished: Option<OnFinished>,
    device: Option<String>,
    /// Open the device at the rate of the track.
    exact: bool,
    speaker: Option<Arc<dyn Speaker>>,
    /// Of the tracks that open from now on.
    speed: Option<f64>,
    current: Current,
    next: Option<Current>,
    /// Frames of this generation that belong to earlier tracks.
    base: u64,
}

/// A file, or a track of a CUE sheet.
pub fn open_file(path: &Path, seconds: f64) -> Result<Prepared, String> {
    let part = cue::part(path);
    let (path, start) = part
        .as_ref()
        .map_or((path, 0.), |p| (p.file.as_path(), p.start));
    let file = File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "The file was not found.".into(),
        _ => e.to_string(),
    })?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let mut prepared = Prepared::from_reader(file, Some(len), true, start + seconds)?;
    if let Some(part) = part {
        let end = part.end.or(prepared.duration());
        prepared.position = seconds;
        prepared.length = end.map(|end| (end - start).max(0.));
        if let Some(end) = end {
            let rate = f64::from(prepared.sample_rate());
            // The next track starts with the frame after the last one here.
            let frame = |seconds: f64| (seconds * rate).round() as u64;
            let frames = frame(end).saturating_sub(frame(start + seconds));
            let range = mp4::Range { start: 0, frames };
            prepared.input = Box::new(mp4::Trimmed::new(prepared.input, range));
        }
    }
    Ok(prepared)
}

impl Player {
    /// Set before opening a track. The decoder worker may only enqueue a wakeup.
    pub fn on_finished(&mut self, notify: impl Fn() + Send + Sync + 'static) {
        self.on_finished = Some(Arc::new(notify));
    }

    /// Start at the beginning if the file cannot seek to the requested position.
    pub fn open(&mut self, path: &Path, seconds: f64, gain: f32) -> Result<(), String> {
        let input = match open_file(path, seconds) {
            Err(_) if seconds > 0. => open_file(path, 0.)?,
            result => result?,
        };
        self.start(input.with_gain(gain), false)?;
        self.current.path = Some(path.to_owned());
        Ok(())
    }

    /// Continue with this file right after the current track.
    pub fn follow_file(&mut self, path: &Path, gain: f32, fade: f32) -> Result<(), String> {
        let input = open_file(path, 0.)?.with_gain(gain);
        self.follow_with(input, Some(path.to_owned()), fade, || true)
    }

    /// `ready` tells whether the current track really ended when its data runs out.
    pub fn follow(
        &mut self,
        prepared: Prepared,
        fade: f32,
        ready: impl Fn() -> bool + Send + 'static,
    ) -> Result<(), String> {
        self.follow_with(prepared, None, fade, ready)
    }

    fn follow_with(
        &mut self,
        prepared: Prepared,
        path: Option<PathBuf>,
        fade: f32,
        ready: impl Fn() -> bool + Send + 'static,
    ) -> Result<(), String> {
        let Some(p) = self.output.as_ref().filter(|_| !self.finished()) else {
            return Err("Nothing is playing.".into());
        };
        // The device has to open again for another rate, if it could follow the current one.
        if self.exact
            && self.speaker.is_none()
            && p.rate == self.current.rate
            && p.rate != prepared.sample_rate()
        {
            return Err("The next track has another sample rate.".into());
        }
        let prepared = self.at_speed(prepared);
        let mut pending = p.clock.pending.lock().unwrap();
        if pending.boundary.is_some() {
            return Err("The next track has already started.".into());
        }
        self.next = Some(Current::new(&prepared, path));
        pending.follow = Some(Follow {
            voice: Voice::new(prepared, p.rate),
            fade: fade.clamp(0., 12.),
            ready: Box::new(ready),
        });
        Ok(())
    }

    pub fn has_next(&self) -> bool {
        self.next.is_some()
    }

    /// The following track is audible now. Position and duration belong to it from here on.
    pub fn changed(&mut self) -> bool {
        self.output.as_ref().is_some_and(|p| p.clock.crossed()) && self.adopt()
    }

    fn adopt(&mut self) -> bool {
        let Some(p) = &self.output else { return false };
        let Some(boundary) = p.clock.pending.lock().unwrap().boundary.take() else {
            return false;
        };
        self.base = boundary;
        self.current = self.next.take().unwrap_or_default();
        true
    }

    /// Returns true if the following track had already begun and is the current one now.
    pub fn cancel_next(&mut self) -> bool {
        if let Some(p) = &self.output {
            p.clock.pending.lock().unwrap().follow = None;
        }
        let begun = self.adopt();
        self.next = None;
        begun
    }

    /// Change the loudness correction of the current track.
    pub fn set_gain(&mut self, gain: f32) {
        self.current.gain = gain;
        if let Some(p) = &self.output {
            p.clock.pending.lock().unwrap().gain = Some(gain);
        }
    }

    /// Used the next time an output opens. `None` follows the system.
    pub fn set_device(&mut self, id: Option<String>) {
        self.device = id;
    }

    /// Used the next time an output opens. Without a conversion the device gets every sample as
    /// it is in the file, as long as nothing else changes the sound.
    pub fn set_exact(&mut self, exact: bool) {
        self.exact = exact;
    }

    /// Used the next time an output opens, in place of the device.
    pub fn set_speaker(&mut self, speaker: Option<Arc<dyn Speaker>>) {
        self.speaker = speaker;
    }

    /// Used by tracks that open or jump later. The pitch stays.
    pub fn set_speed(&mut self, speed: f64) {
        self.speed = Some(speed);
    }

    fn at_speed(&self, prepared: Prepared) -> Prepared {
        prepared.with_speed(self.speed.unwrap_or(1.))
    }

    pub fn start(&mut self, prepared: Prepared, paused: bool) -> Result<(), String> {
        let prepared = self.at_speed(prepared);
        let current = Current::new(&prepared, None);
        self.stop();
        self.output = Some(Playback::start(
            prepared,
            self.device.as_deref(),
            self.exact,
            self.speaker.clone(),
            self.settings.clone(),
            paused,
            self.on_finished.clone(),
        )?);
        self.current = current;
        Ok(())
    }

    fn play_at(&mut self, seconds: f64) -> Result<(), String> {
        let path = self.current.path.as_ref().ok_or("No file")?;
        let prepared = open_file(path, seconds)?.with_gain(self.current.gain);
        let prepared = self.at_speed(prepared);
        self.current.speed = prepared.speed;
        if let Some(p) = &self.output {
            let mut pending = p.clock.pending.lock().unwrap();
            // A speaker would first play what it has received.
            if !self.finished() && self.speaker.is_none() {
                // Seeking invalidates buffered frames but keeps the device open.
                let id = p.clock.generation.fetch_add(1, Relaxed).wrapping_add(1);
                p.clock.rendered.store(0, Relaxed);
                for peak in &p.clock.peaks {
                    peak.store(0, Relaxed);
                }
                pending.seek = Some((id, Voice::new(prepared, p.rate)));
                // Without a boundary the following track is still waiting.
                if pending.boundary.take().is_some() {
                    self.next = None;
                }
                p.worker.as_ref().unwrap().thread().unpark();
                self.base = 0;
                self.current.offset = seconds;
                return Ok(());
            }
        }
        self.output = Some(Playback::start(
            prepared,
            self.device.as_deref(),
            self.exact,
            self.speaker.clone(),
            self.settings.clone(),
            false,
            self.on_finished.clone(),
        )?);
        self.next = None;
        self.base = 0;
        self.current.offset = seconds;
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
            self.release();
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

    /// Close the output but keep the file and position.
    pub fn release(&mut self) {
        self.current.offset = self.position();
        self.output = None;
        self.next = None;
        self.base = 0;
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        if !seconds.is_finite() || self.current.path.is_none() {
            return Err("Invalid playback position.".into());
        }
        let seconds = seconds.clamp(0., self.current.duration.unwrap_or(f64::INFINITY));
        if self.output.is_some() && !self.finished() && Some(seconds) != self.current.duration {
            self.play_at(seconds)?;
        } else {
            self.release();
            self.current.offset = seconds;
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

    /// Correct a headphone, and mix some of each side into the other one.
    pub fn set_headphones(&mut self, correction: Option<Correction>, crossfeed: bool) {
        let mut settings = self.settings.lock().unwrap();
        settings.correction = correction.map(Arc::new);
        settings.crossfeed = crossfeed;
    }

    pub fn stop(&mut self) {
        self.output = None;
        self.current = Current::default();
        self.next = None;
        self.base = 0;
    }

    pub fn position(&self) -> f64 {
        let frames = self.output.as_ref().map_or(0., |p| {
            let frames = p.clock.rendered.load(Relaxed).saturating_sub(self.base);
            frames as f64 / f64::from(p.rate) * self.current.speed
        });
        let end = self.current.duration.unwrap_or(f64::INFINITY);
        (self.current.offset + frames).min(end)
    }

    pub fn duration(&self) -> Option<f64> {
        self.current.duration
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
            None => self.current.duration == Some(self.current.offset),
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

    /// Pull the sound since the last call, only while visible. The device callback never runs the FFT.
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
        Some(crate::spectrum::bands(&samples))
    }

    pub fn sample_rate(&self) -> u32 {
        self.current.rate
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
            current: Current {
                offset: 60.,
                duration: Some(90.),
                ..Current::default()
            },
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

    fn tone(from: usize, frames: usize, level: f32) -> Prepared {
        let wave = move |i| ((from + i) as f64 * TAU * 440. / 48_000.).sin() as f32 * level;
        let samples: Vec<_> = (0..frames).map(wave).collect();
        let rate = 48_000.try_into().unwrap();
        Prepared {
            input: Box::new(rodio::buffer::SamplesBuffer::new(
                1.try_into().unwrap(),
                rate,
                samples,
            )),
            position: 0.,
            length: None,
            gain: 1.,
            speed: 1.,
        }
    }

    fn follow(clock: &Clock, prepared: Prepared, fade: f32, ready: bool) {
        clock.pending.lock().unwrap().follow = Some(Follow {
            voice: Voice::new(prepared, 48_000),
            fade,
            ready: Box::new(move || ready),
        });
    }

    fn drain(feed: &mut Feed, clock: &Clock) -> Vec<f32> {
        let mut out = vec![];
        loop {
            feed.start_fade(clock);
            for _ in 0..240 {
                let Some([left, _]) = feed.frame(clock) else {
                    return out;
                };
                out.push(left);
            }
        }
    }

    #[test]
    fn the_next_track_continues_without_a_gap_at_its_own_gain() {
        let clock = Clock::default();
        let mut feed = Feed::new(Voice::new(tone(0, 1001, 0.5), 48_000), 48_000);
        follow(&clock, tone(1001, 999, 0.5).with_gain(0.5), 0., true);
        let out = drain(&mut feed, &clock);
        assert_eq!(out.len(), 2000);
        assert_eq!(clock.pending.lock().unwrap().boundary, Some(1001));
        for (i, sample) in out.iter().enumerate() {
            let level = if i < 1001 { 0.5 } else { 0.25 };
            let wave = (i as f64 * TAU * 440. / 48_000.).sin() as f32 * level;
            assert!((sample - wave).abs() < 1e-4, "{i}: {sample} {wave}");
        }
        clock.rendered.store(1000, Relaxed);
        assert!(!clock.crossed());
        clock.rendered.store(1001, Relaxed);
        assert!(clock.crossed());
    }

    #[test]
    fn a_broken_stream_or_an_unnoticed_change_does_not_skip_ahead() {
        let clock = Clock::default();
        let mut feed = Feed::new(Voice::new(tone(0, 100, 0.5), 48_000), 48_000);
        follow(&clock, tone(0, 100, 0.5), 0., false);
        assert_eq!(drain(&mut feed, &clock).len(), 100);
        assert!(clock.pending.lock().unwrap().follow.is_some());
        follow(&clock, tone(0, 100, 0.5), 0., true);
        assert_eq!(drain(&mut feed, &clock).len(), 100);
        follow(&clock, tone(0, 100, 0.5), 0., true);
        assert_eq!(drain(&mut feed, &clock).len(), 0);
        clock.generation.store(1, Relaxed);
        clock.pending.lock().unwrap().boundary = None;
        assert_eq!(drain(&mut feed, &clock).len(), 0);
    }

    #[test]
    fn a_crossfade_overlaps_the_tracks_and_keeps_the_level() {
        let clock = Clock::default();
        let mut feed = Feed::new(Voice::new(tone(0, 48_000, 0.5), 48_000), 48_000);
        follow(&clock, tone(0, 48_000, 0.5), 0.5, true);
        let out = drain(&mut feed, &clock);
        assert_eq!(out.len(), 96_000 - 24_000);
        assert_eq!(clock.pending.lock().unwrap().boundary, Some(24_000));
        let steps = out.windows(2).map(|w| (w[1] - w[0]).abs());
        assert!(steps.fold(0., f32::max) < 0.05);
        assert!(out.iter().all(|s| s.abs() < 0.72));
    }

    #[test]
    fn loudness_never_boosts_a_peak_over_full_scale() {
        assert_eq!(loudness(0., None), 1.);
        assert!((loudness(-6.0206, None) - 0.5).abs() < 1e-4);
        assert!((loudness(6.0206, Some(0.25)) - 2.).abs() < 1e-3);
        assert!((loudness(6.0206, Some(0.8)) - 1.25).abs() < 1e-3);
        assert_eq!(loudness(6., None), 1.);
        assert_eq!(loudness(f32::NAN, None), 1.);
        // A cut stays a cut even if the peak is already above full scale.
        assert!((loudness(-6.0206, Some(1.2)) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn vorbis_starts_after_empty_first_packet() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/tone.ogg");
        let samples: Vec<_> = stereo(open_file(&path, 0.).unwrap().input, 48_000)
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
                let input = open_file(&data.join(name), seconds)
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
        assert!(player.open(Path::new(""), 0., 1.).is_err());
        assert!(player.follow_file(Path::new(""), 1., 0.).is_err());
        assert!(!player.changed() && !player.cancel_next());
        assert!(!player.playing() && !player.finished());
        assert_eq!(player.duration(), None);
        assert_eq!(player.position(), 0.);
        assert_eq!(player.output_rate(), None);
        assert_eq!(player.peaks(), [0.; 2]);
    }

    #[test]
    fn neutral_bypass_preamp_and_volume() {
        let mut settings = Settings::default();
        let mut eq = Eq::new(&settings, 48_000);
        assert!(eq.filters.is_empty());
        assert_eq!(eq.process([0.3, -0.75]), [0.3, -0.75]);
        settings.preamp = -24.;
        settings.volume = 0.5;
        let mut eq = Eq::new(&settings, 48_000);
        assert!((eq.process([1., 0.])[0] - 0.03154787).abs() < 1e-6);
    }

    #[test]
    fn each_band_matches_the_plot_without_crosstalk() {
        for (index, hz) in EQ_HZ.into_iter().enumerate() {
            let mut settings = Settings::default();
            settings.bands[index] = if index % 2 == 0 { 6. } else { -6. };
            let mut eq = Eq::new(&settings, 48_000);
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
