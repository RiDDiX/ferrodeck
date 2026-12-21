//! Opus in Ogg and Matroska. Rodio cannot register codecs beyond its own set.
use crate::player::Media;
use rodio::{ChannelCount, SampleRate, Source, source::SeekError};
use std::{
    io::{self, BufReader, Read, Seek, SeekFrom},
    time::Duration,
};
use symphonia::{
    core::{
        audio::{Channels, SampleBuffer},
        codecs::{CodecRegistry, Decoder, DecoderOptions},
        errors::Error,
        formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
        io::{MediaSource, MediaSourceStream},
        probe::Hint,
        units::Time,
    },
    default::get_probe,
};
use symphonia_adapter_libopus::OpusDecoder;

const RATE: u32 = 48_000;
// RFC 7845 asks for 80 ms of decoding before the target of a seek.
const PREROLL: f64 = 0.08;

pub fn detect(head: &[u8]) -> bool {
    let contains = |name: &[u8]| head.windows(name.len()).any(|part| part == name);
    head.starts_with(b"OggS") && contains(b"OpusHead")
        || head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) && contains(b"A_OPUS")
}

struct Input {
    reader: BufReader<Box<dyn Media>>,
    bytes: Option<u64>,
    seekable: bool,
}

impl Read for Input {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buffer)
    }
}

impl Seek for Input {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.reader.seek(position)
    }
}

impl MediaSource for Input {
    fn is_seekable(&self) -> bool {
        self.seekable
    }

    fn byte_len(&self) -> Option<u64> {
        self.bytes
    }
}

pub struct Opus {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    channels: ChannelCount,
    duration: Option<Duration>,
    /// Encoder padding in frames. Timestamps include it.
    delay: u32,
    /// The decoder removes the padding from the first packet only.
    fresh: bool,
    samples: Vec<f32>,
    next: usize,
    skip: usize,
}

impl Opus {
    pub fn new(
        reader: BufReader<Box<dyn Media>>,
        bytes: Option<u64>,
        seekable: bool,
    ) -> Result<Self, String> {
        let input = Input {
            reader,
            bytes,
            seekable: seekable && bytes.is_some(),
        };
        let stream = MediaSourceStream::new(Box::new(input), Default::default());
        let options = FormatOptions {
            enable_gapless: true,
            ..Default::default()
        };
        let format = get_probe()
            .format(&Hint::new(), stream, &options, &Default::default())
            .map_err(|e| e.to_string())?
            .format;
        let track = format.default_track().ok_or("No audio track.")?;
        let mut params = track.codec_params.clone();
        // Matroska leaves the channels to the Opus header.
        let head = params.extra_data.as_deref().filter(|h| h.len() >= 19);
        let head = head.ok_or("Invalid Opus header.")?;
        let count = u16::from(head[9]);
        let delay = u32::from(u16::from_le_bytes([head[10], head[11]]));
        let channels = ChannelCount::new(count).ok_or("Invalid Opus header.")?;
        if params.channels.is_none() {
            params.with_channels(Channels::from_bits_truncate((1 << count.min(8)) - 1));
        }
        params.with_sample_rate(RATE);
        let mut codecs = CodecRegistry::new();
        codecs.register_all::<OpusDecoder>();
        let decoder = codecs
            .make(&params, &DecoderOptions::default())
            .map_err(|e| e.to_string())?;
        let duration = params
            .time_base
            .zip(params.n_frames)
            .map(|(base, frames)| Duration::from(base.calc_time(frames)))
            .map(|time| time.saturating_sub(Duration::from_secs(delay.into()) / RATE));
        Ok(Self {
            track: track.id,
            channels,
            duration,
            delay,
            fresh: true,
            format,
            decoder,
            samples: Vec::new(),
            next: 0,
            skip: 0,
        })
    }

    fn decode(&mut self) -> Result<(), Error> {
        let packet = self.format.next_packet()?;
        if packet.track_id() != self.track {
            return Ok(());
        }
        match self.decoder.decode(&packet) {
            Ok(audio) => {
                self.fresh = false;
                let mut buffer = SampleBuffer::<f32>::new(audio.capacity() as u64, *audio.spec());
                buffer.copy_interleaved_ref(audio);
                self.samples.clear();
                self.samples.extend_from_slice(buffer.samples());
                self.next = self.skip.min(self.samples.len());
                self.skip -= self.next;
                Ok(())
            }
            // One damaged packet should not end the track.
            Err(Error::DecodeError(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

impl Iterator for Opus {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        while self.next == self.samples.len() {
            self.decode().ok()?;
        }
        self.next += 1;
        Some(self.samples[self.next - 1])
    }
}

impl Source for Opus {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE).unwrap()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.duration
    }

    fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        let failed = |e: Error| SeekError::Other(std::sync::Arc::new(e));
        let delay = f64::from(self.delay) / f64::from(RATE);
        let target = position.as_secs_f64() + delay;
        let to = SeekTo::Time {
            time: Time::from((target - PREROLL).max(0.)),
            track_id: Some(self.track),
        };
        let reached = self
            .format
            .seek(SeekMode::Accurate, to)
            .map_err(failed)?
            .actual_ts;
        let base = self
            .format
            .tracks()
            .iter()
            .find(|t| t.id == self.track)
            .and_then(|t| t.codec_params.time_base);
        let start = base.map_or(target, |base| {
            let time = base.calc_time(reached);
            time.seconds as f64 + time.frac
        });
        self.decoder.reset();
        self.samples.clear();
        self.next = 0;
        let trimmed = if self.fresh { delay } else { 0. };
        let frames = ((target - start - trimmed).max(0.) * f64::from(RATE)).round() as usize;
        self.skip = frames * usize::from(self.channels.get());
        Ok(())
    }
}
