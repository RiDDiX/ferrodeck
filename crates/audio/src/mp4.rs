//! AAC encoders add silence around a track. MP4 files name the part to play.
use rodio::{ChannelCount, SampleRate, Source, source::SeekError};
use std::{
    io::{Read, Seek, SeekFrom},
    time::Duration,
};

const LIMIT: u64 = 32 << 20;

/// The first frame and the number of frames to play.
#[derive(Debug, PartialEq)]
pub struct Range {
    pub start: u64,
    pub frames: u64,
}

fn number(data: &[u8], at: usize, size: usize) -> Option<u64> {
    let bytes = data.get(at..at + size)?;
    Some(bytes.iter().fold(0, |n, &b| n << 8 | u64::from(b)))
}

fn boxes(mut data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let size = usize::try_from(number(data, 0, 4)?).ok()?;
        let size = if size == 0 { data.len() } else { size };
        let (item, rest) = data.split_at_checked(size)?;
        data = rest;
        Some((item.get(4..8)?, &item[8..]))
    })
}

fn find<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |data, kind| {
        boxes(data).find(|b| b.0 == *kind).map(|b| b.1)
    })
}

/// Without `whole`, stop at the audio instead of looking behind it.
fn index(reader: &mut (impl Read + Seek), whole: bool) -> Option<Vec<u8>> {
    loop {
        let mut head = [0; 16];
        reader.read_exact(&mut head[..8]).ok()?;
        let mut body = number(&head, 0, 4)?.checked_sub(8);
        if number(&head, 0, 4)? == 1 {
            reader.read_exact(&mut head[8..]).ok()?;
            body = number(&head, 8, 8)?.checked_sub(16);
        }
        let body = body?;
        match &head[4..8] {
            b"moov" => {
                let mut data = Vec::new();
                reader.take(body.min(LIMIT)).read_to_end(&mut data).ok()?;
                return (data.len() as u64 == body).then_some(data);
            }
            b"mdat" if !whole => return None,
            _ => reader.seek_relative(body.try_into().ok()?).ok()?,
        }
    }
}

fn itunes(moov: &[u8]) -> Option<Range> {
    let tags = find(moov, &[b"udta", b"meta"])?.get(4..)?;
    let entry = boxes(find(tags, &[b"ilst"])?)
        .filter(|b| b.0 == b"----")
        .find(|b| find(b.1, &[b"name"]).is_some_and(|n| n.ends_with(b"iTunSMPB")))?;
    let text = std::str::from_utf8(find(entry.1, &[b"data"])?.get(8..)?).ok()?;
    let mut fields = text.split_whitespace().skip(1);
    let mut field = || u64::from_str_radix(fields.next()?, 16).ok();
    let (start, _, frames) = (field()?, field()?, field()?);
    (frames > 0).then_some(Range { start, frames })
}

fn parse(moov: &[u8]) -> Option<Range> {
    if let Some(range) = itunes(moov) {
        return Some(range);
    }
    let track = boxes(moov)
        .filter(|b| b.0 == b"trak")
        .find(|b| find(b.1, &[b"mdia", b"hdlr"]).is_some_and(|h| h.get(8..12) == Some(b"soun")))?
        .1;
    let wide = |data: &[u8]| data.first() == Some(&1);
    let scale = |header: &[u8]| number(header, if wide(header) { 20 } else { 12 }, 4);
    let movie = scale(find(moov, &[b"mvhd"])?).filter(|&n| n > 0)?;
    let media = scale(find(track, &[b"mdia", b"mdhd"])?)?;

    let list = find(track, &[b"edts", b"elst"])?;
    let size = if wide(list) { 8 } else { 4 };
    // An empty edit only delays the start.
    let mut edits = list
        .get(8..)?
        .chunks_exact(2 * size + 4)
        .filter_map(|entry| {
            let start = number(entry, size, size)?;
            (start >> (8 * size - 1) == 0).then_some((number(entry, 0, size)?, start))
        });
    let (length, start) = edits.next()?;
    if length == 0 || edits.next().is_some() {
        return None;
    }
    let frames = length.checked_mul(media)? / movie;
    // The list counts in coarse steps. The table of samples knows the exact end.
    let times = find(track, &[b"mdia", b"minf", b"stbl", b"stts"])?;
    let total: u64 = times
        .get(8..)?
        .as_chunks::<8>()
        .0
        .iter()
        .filter_map(|e| Some(number(e, 0, 4)? * number(e, 4, 4)?))
        .sum();
    let exact = total.checked_sub(start)?;
    let near = exact.abs_diff(frames) <= media / movie + 1;
    Some(Range {
        start,
        frames: if near { exact } else { frames.min(exact) },
    })
}

/// Leaves the reader at the beginning again.
pub fn range(reader: &mut (impl Read + Seek), whole: bool) -> Option<Range> {
    let found = index(reader, whole).and_then(|moov| parse(&moov));
    reader.seek(SeekFrom::Start(0)).ok()?;
    found
}

pub struct Trimmed<S> {
    input: S,
    range: Range,
    left: u64,
}

impl<S: Source> Trimmed<S> {
    pub fn new(mut input: S, range: Range) -> Self {
        let skip = range.start * u64::from(input.channels().get());
        for _ in 0..skip {
            if input.next().is_none() {
                break;
            }
        }
        let left = range.frames * u64::from(input.channels().get());
        Self { input, range, left }
    }

    fn time(&self, frames: u64) -> Duration {
        Duration::from_secs_f64(frames as f64 / f64::from(self.input.sample_rate().get()))
    }
}

impl<S: Source> Iterator for Trimmed<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        self.left = self.left.checked_sub(1)?;
        self.input.next()
    }
}

impl<S: Source> Source for Trimmed<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.input.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.input.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.input.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(self.time(self.range.frames))
    }

    fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        self.input
            .try_seek(position + self.time(self.range.start))?;
        let rate = f64::from(self.sample_rate().get());
        let frames = (position.as_secs_f64() * rate) as u64;
        self.left = self.range.frames.saturating_sub(frames) * u64::from(self.channels().get());
        Ok(())
    }
}

#[test]
fn the_added_silence_is_left_out() {
    let item = |kind: &[u8], body: &[u8]| {
        let mut data = (body.len() as u32 + 8).to_be_bytes().to_vec();
        data.extend(kind);
        data.extend(body);
        data
    };
    let words =
        |values: &[u32]| -> Vec<u8> { values.iter().flat_map(|n| n.to_be_bytes()).collect() };
    let track = |edit: u32, length: u32| {
        let mut handler = words(&[0, 0]);
        handler.extend(b"soun");
        let times = item(b"stts", &words(&[0, 2, 9, 1024, 1, 500]));
        let media = [
            item(b"mdhd", &words(&[0, 0, 0, 44100, 9716])),
            item(b"hdlr", &handler),
            item(b"minf", &item(b"stbl", &times)),
        ]
        .concat();
        let edits = item(
            b"edts",
            &item(b"elst", &words(&[0, 1, length, edit, 1 << 16])),
        );
        let header = item(b"mvhd", &words(&[0, 0, 0, 1000, 220]));
        [
            header,
            item(b"trak", &[edits, item(b"mdia", &media)].concat()),
        ]
        .concat()
    };
    let range = |start, frames| Some(Range { start, frames });
    assert_eq!(parse(&track(1024, 197)), range(1024, 8692));
    // An edit that ends earlier wins over the sample table.
    assert_eq!(parse(&track(1024, 100)), range(1024, 4410));
    assert_eq!(parse(&track(u32::MAX, 100)), None);

    let mut data = words(&[1, 0]);
    data.extend(b" 00000000 00000840 000001CA 0000000000003F31 00000000");
    let mut name = words(&[0]);
    name.extend(b"iTunSMPB");
    let entry = [item(b"name", &name), item(b"data", &data)].concat();
    let mut meta = words(&[0]);
    meta.extend(item(b"ilst", &item(b"----", &entry)));
    let tags = item(b"udta", &item(b"meta", &meta));
    let moov = [track(1024, 197), tags].concat();
    assert_eq!(parse(&moov), range(0x840, 0x3F31));

    let mut file = item(b"ftyp", b"M4A ");
    file.extend(item(b"mdat", &[0; 32]));
    file.extend(item(b"moov", &moov));
    let mut file = std::io::Cursor::new(file);
    assert_eq!(super::mp4::range(&mut file, false), None);
    assert_eq!(super::mp4::range(&mut file, true), range(0x840, 0x3F31));
    assert_eq!(file.position(), 0);
    for end in 0..moov.len() {
        parse(&moov[..end]);
    }
}
