//! Faster or slower speech at the same pitch, by overlapping similar pieces (WSOLA).
use crate::player::Stereo;

/// Seconds that one piece adds, and how far the best place for it may lie away.
const PIECE: f64 = 0.02;
const SEARCH: f64 = 0.01;
/// Every fourth frame is enough to compare.
const STEP: usize = 4;

pub(crate) struct Stretch {
    speed: f64,
    piece: usize,
    search: usize,
    input: Vec<Stereo>,
    /// Where the next piece belongs in `input`.
    at: f64,
    /// What would follow the last piece.
    tail: Vec<Stereo>,
    output: std::vec::IntoIter<Stereo>,
    end: bool,
}

impl Stretch {
    pub fn new(speed: f64, rate: u32) -> Self {
        let frames = |seconds| (seconds * f64::from(rate)) as usize;
        Self {
            speed,
            piece: frames(PIECE),
            search: frames(SEARCH),
            input: Vec::new(),
            at: 0.,
            tail: Vec::new(),
            output: Vec::new().into_iter(),
            end: false,
        }
    }

    /// The place near `middle` that continues the last piece best.
    fn best(&self, middle: usize) -> usize {
        let mono = |f: &Stereo| f[0] + f[1];
        let from = middle.saturating_sub(self.search);
        (from..=middle + self.search)
            .step_by(STEP)
            .map(|start| {
                let (mut product, mut energy) = (0., 1e-6);
                let piece = &self.input[start..start + self.piece];
                for (a, b) in (self.tail.iter().zip(piece)).step_by(STEP) {
                    product += mono(a) * mono(b);
                    energy += mono(b) * mono(b);
                }
                (start, product / energy.sqrt())
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(middle, |(start, _)| start)
    }

    pub fn next(&mut self, mut source: impl FnMut() -> Option<Stereo>) -> Option<Stereo> {
        loop {
            if let Some(frame) = self.output.next() {
                return Some(frame);
            }
            let middle = self.at as usize;
            let need = middle + self.search + 2 * self.piece;
            while !self.end && self.input.len() < need {
                match source() {
                    Some(frame) => self.input.push(frame),
                    None => self.end = true,
                }
            }
            if middle >= self.input.len() {
                return None;
            }
            // Silence completes the last pieces.
            self.input.resize(need.max(self.input.len()), [0.; 2]);
            let start = if self.tail.is_empty() {
                middle
            } else {
                self.best(middle)
            };
            let mut piece = self.input[start..start + self.piece].to_vec();
            for (i, (to, from)) in piece.iter_mut().zip(&self.tail).enumerate() {
                let mix = (i as f32 + 0.5) / self.piece as f32;
                *to = [0, 1].map(|c| from[c] + mix * (to[c] - from[c]));
            }
            self.tail = self.input[start + self.piece..start + 2 * self.piece].to_vec();
            self.output = piece.into_iter();
            if self.end {
                // Do not count the silence as input again.
                let real = self.input.iter().rposition(|f| *f != [0.; 2]);
                self.input.truncate(real.map_or(0, |i| i + 1).max(middle));
            }
            self.at += self.piece as f64 * self.speed;
            let done = (self.at as usize)
                .saturating_sub(self.search)
                .min(self.input.len());
            self.input.drain(..done);
            self.at -= done as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    #[test]
    fn speech_gets_shorter_but_not_higher() {
        const RATE: usize = 48_000;
        for speed in [0.5, 0.8, 1.25, 2., 3.] {
            let mut stretch = Stretch::new(speed, RATE as u32);
            let mut frames = (0..RATE * 2).map(|i| {
                let x = (TAU * 200. * i as f64 / RATE as f64).sin() as f32 * 0.5;
                [x, -x * 0.5]
            });
            let out: Vec<_> = std::iter::from_fn(|| stretch.next(|| frames.next())).collect();
            let seconds = out.len() as f64 / RATE as f64;
            assert!((seconds - 2. / speed).abs() < 0.03, "{speed}: {seconds} s");
            let body = &out[..(out.len() - RATE / 20)];
            let crossings = body.windows(2).filter(|w| w[0][0] < 0. && w[1][0] >= 0.);
            let hz = crossings.count() as f64 * RATE as f64 / body.len() as f64;
            assert!((hz - 200.).abs() < 3., "{speed}: {hz} Hz");
            // No clicks and no holes.
            let step = body.windows(2).map(|w| (w[1][0] - w[0][0]).abs());
            assert!(step.fold(0., f32::max) < 0.03);
            let peak = |part: &[Stereo]| part.iter().fold(0_f32, |m, f| m.max(f[0].abs()));
            let (parts, _) = body.as_chunks::<{ RATE / 100 }>();
            assert!(parts.iter().all(|part| peak(part) > 0.4));
        }
    }
}
