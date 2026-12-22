//! The loudest moments of a whole track, for the seek bar.
use crate::Prepared;

/// Bars per track.
pub const WAVEFORM: usize = 200;

/// Decode everything once. Stops as soon as `wanted` says no.
pub fn waveform(track: Prepared, wanted: impl Fn() -> bool) -> Option<Vec<u8>> {
    /// Frames that share one value while the length is unknown.
    const BLOCK: usize = 1024;
    let (mut blocks, mut samples) = (Vec::new(), track.samples());
    loop {
        let (mut sum, mut count) = (0., 0);
        for sample in samples.by_ref().take(BLOCK) {
            sum += f64::from(sample).powi(2);
            count += 1;
        }
        if count == 0 {
            break;
        }
        blocks.push((sum / count as f64).sqrt() as f32);
        if !wanted() {
            return None;
        }
    }
    let most = blocks.iter().copied().fold(0., f32::max);
    if most <= 0. {
        return None;
    }
    Some(
        (0..WAVEFORM)
            .map(|i| {
                let place = |i| i * blocks.len() / WAVEFORM;
                let part = &blocks[place(i)..place(i + 1).max(place(i) + 1)];
                let level = part.iter().sum::<f32>() / part.len() as f32;
                (level / most * 255.).round() as u8
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn bars_follow_the_level() {
        // Two seconds of 8 kHz mono. The second half is half as loud.
        let mut wav = b"RIFF\xa4\x3e\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x80\x3e\0\0".to_vec();
        wav.extend((0..16_000).map(|i| {
            let level = if i < 8000 { 100. } else { 50. };
            (128. + (f64::from(i) * 0.7).sin() * level) as u8
        }));
        let open = || {
            let bytes = Some(wav.len() as u64);
            Prepared::from_reader(Cursor::new(wav.clone()), bytes, true, 0.).unwrap()
        };
        let bars = waveform(open(), || true).unwrap();
        assert_eq!(bars.len(), WAVEFORM);
        assert!(bars[..90].iter().all(|b| *b > 235), "{bars:?}");
        assert!(
            bars[110..].iter().all(|b| (110..145).contains(b)),
            "{bars:?}"
        );
        assert_eq!(waveform(open(), || false), None);
    }
}
