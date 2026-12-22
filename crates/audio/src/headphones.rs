//! Correction of a headphone by measured filters, and a hint of the other channel in each ear.
use crate::player::Stereo;
use std::f64::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Peak,
    LowShelf,
    HighShelf,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    kind: Kind,
    hz: f64,
    gain: f64,
    q: f64,
}

/// A second-order section, shared by both channels.
#[derive(Clone)]
pub(crate) struct Biquad {
    /// b0, b1, b2, a1, a2.
    coefficients: [f64; 5],
    delay: [[f64; 2]; 2],
}

impl Biquad {
    pub fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Self {
            coefficients: [b[0], b[1], b[2], a[1], a[2]].map(|c| c / a[0]),
            delay: [[0.; 2]; 2],
        }
    }

    pub fn process(&mut self, channel: usize, x: f64) -> f64 {
        let [b0, b1, b2, a1, a2] = self.coefficients;
        let [z1, z2] = &mut self.delay[channel];
        let y = b0 * x + *z1;
        *z1 = b1 * x - a1 * y + *z2;
        *z2 = b2 * x - a2 * y;
        y
    }
}

impl Shape {
    /// https://www.w3.org/TR/audio-eq-cookbook/
    fn filter(&self, rate: f64) -> Option<Biquad> {
        if self.hz >= rate / 2. || self.gain == 0. {
            return None;
        }
        let (sin, cos) = (TAU * self.hz / rate).sin_cos();
        let alpha = sin / (2. * self.q);
        let a = 10_f64.powf(self.gain / 40.);
        if self.kind == Kind::Peak {
            return Some(Biquad::new(
                [1. + alpha * a, -2. * cos, 1. - alpha * a],
                [1. + alpha / a, -2. * cos, 1. - alpha / a],
            ));
        }
        // The high shelf mirrors the low one.
        let cos = if self.kind == Kind::LowShelf {
            cos
        } else {
            -cos
        };
        let sign = if self.kind == Kind::LowShelf { 1. } else { -1. };
        let (up, down, root) = (a + 1., a - 1., 2. * a.sqrt() * alpha);
        Some(Biquad::new(
            [
                a * (up - down * cos + root),
                sign * 2. * a * (down - up * cos),
                a * (up - down * cos - root),
            ],
            [
                up + down * cos + root,
                sign * -2. * (down + up * cos),
                up + down * cos - root,
            ],
        ))
    }
}

/// Filters in the text format of Equalizer APO, which AutoEq uses too.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Correction {
    preamp: f64,
    shapes: Vec<Shape>,
}

impl Correction {
    pub fn parse(text: &str) -> Option<Self> {
        const MOST: usize = 32;
        let mut correction = Self::default();
        for line in text.lines() {
            let Some((name, rest)) = line.split_once(':') else {
                continue;
            };
            let words: Vec<_> = rest.split_whitespace().collect();
            let value = |key: &str| {
                let at = words.iter().position(|w| w.eq_ignore_ascii_case(key))?;
                words.get(at + 1)?.replace(',', ".").parse::<f64>().ok()
            };
            let name = name.trim().to_ascii_lowercase();
            if name == "preamp" {
                let gain = words.first()?.replace(',', ".").parse::<f64>().ok()?;
                correction.preamp = Some(gain).filter(|g| (-40.0..=20.).contains(g))?;
            } else if name.starts_with("filter") && words.first() == Some(&"ON") {
                let kind = match *words.get(1)? {
                    "PK" | "PEQ" => Kind::Peak,
                    "LSC" | "LS" => Kind::LowShelf,
                    "HSC" | "HS" => Kind::HighShelf,
                    // Half of a correction is worse than none.
                    _ => return None,
                };
                let shape = Shape {
                    kind,
                    hz: value("Fc").filter(|hz| (10.0..=24_000.).contains(hz))?,
                    gain: value("Gain").filter(|g| (-30.0..=30.).contains(g))?,
                    q: value("Q")
                        .map_or(Some(0.707), |q| (0.05..=30.).contains(&q).then_some(q))?,
                };
                correction.shapes.push(shape);
            }
        }
        (1..=MOST)
            .contains(&correction.shapes.len())
            .then_some(correction)
    }

    pub(crate) fn gain(&self) -> f32 {
        10_f64.powf(self.preamp / 20.) as f32
    }

    pub(crate) fn filters(&self, rate: f64) -> impl Iterator<Item = Biquad> {
        self.shapes.iter().filter_map(move |s| s.filter(rate))
    }
}

/// The low frequencies of one side reach the other ear as from speakers.
/// Values of Bauer's circuit as in bs2b: 700 Hz and 4.5 dB.
#[derive(Clone)]
pub(crate) struct Crossfeed {
    low: [f64; 2],
    high: [f64; 3],
    gain: f64,
    lows: [f64; 2],
    highs: [f64; 2],
    last: [f64; 2],
}

impl Crossfeed {
    pub fn new(rate: f64) -> Self {
        const CUT: f64 = 700.;
        const FEED: f64 = 4.5;
        let low_db = FEED * -5. / 6. - 3.;
        let low = 10_f64.powf(low_db / 20.);
        let high = 1. - 10_f64.powf((FEED / 6. - 3.) / 20.);
        let cut = CUT * 2_f64.powf((low_db - 20. * high.log10()) / 12.);
        let pole = |hz: f64| (-TAU * hz / rate).exp();
        let (a, b) = (pole(CUT), pole(cut));
        Self {
            low: [low * (1. - a), a],
            high: [1. - high * (1. - b), -b, b],
            gain: 1. / (1. - high + low),
            lows: [0.; 2],
            highs: [0.; 2],
            last: [0.; 2],
        }
    }

    pub fn process(&mut self, frame: Stereo) -> Stereo {
        let input = frame.map(f64::from);
        for (c, x) in input.into_iter().enumerate() {
            self.lows[c] = self.low[0] * x + self.low[1] * self.lows[c];
            self.highs[c] =
                self.high[0] * x + self.high[1] * self.last[c] + self.high[2] * self.highs[c];
        }
        self.last = input;
        [0, 1].map(|c| ((self.highs[c] + self.lows[1 - c]) * self.gain) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.;

    /// Level of a sine in dB after `process`, for both channels.
    fn level(hz: f64, mut process: impl FnMut(Stereo) -> Stereo) -> [f64; 2] {
        let (mut input, mut output) = (0., [0.; 2]);
        for i in 0..48_000 {
            let x = (TAU * hz * f64::from(i) / RATE).sin() as f32 * 0.2;
            let out = process([x, 0.]);
            if i >= 24_000 {
                input += f64::from(x).powi(2);
                for (sum, y) in output.iter_mut().zip(out) {
                    *sum += f64::from(y).powi(2);
                }
            }
        }
        output.map(|o| 10. * (o / input).log10())
    }

    #[test]
    fn filters_reach_their_gain_at_the_right_place() {
        let text = "Preamp: -6,5 dB\r\n# a comment\nFilter 1: ON LSC Fc 105 Hz Gain 6.0 dB Q 0.70\n\
                    Filter 2: ON PK Fc 3000 Hz Gain -4.0 dB Q 2.0\n\
                    Filter 3: OFF PK Fc 500 Hz Gain 9 dB Q 1\n\
                    Filter 4: ON HSC Fc 9000 Hz Gain 3 dB Q 0.70\n";
        let correction = Correction::parse(text).unwrap();
        assert!((correction.gain() - 0.4732).abs() < 1e-4);
        let mut filters: Vec<_> = correction.filters(RATE).collect();
        assert_eq!(filters.len(), 3);
        for (hz, db) in [(20., 6.), (105., 3.), (3000., -3.9), (20_000., 3.)] {
            let [left, _] = level(hz, |[x, r]| {
                let y = filters.iter_mut().fold(x.into(), |x, f| f.process(0, x));
                [y as f32, r]
            });
            assert!((left - db).abs() < 0.25, "{hz} Hz: {left}");
        }
    }

    #[test]
    fn other_text_is_no_correction() {
        for text in [
            "",
            "Preamp: -3 dB",
            "<html>",
            "Filter 1: ON PK Fc 1000 Hz Gain 90 dB Q 1",
            "Filter 1: ON PK Fc 0 Hz Gain 3 dB Q 1",
            "Filter 1: ON NO Fc 1000 Hz",
        ] {
            assert_eq!(Correction::parse(text), None, "{text}");
        }
    }

    #[test]
    fn crossfeed_moves_the_bass_and_leaves_the_middle() {
        let mut feed = Crossfeed::new(RATE);
        let [near, far] = level(60., |f| feed.process(f));
        assert!((near - far - 4.5).abs() < 0.3, "{near} {far}");
        let [near, far] = level(8000., |f| feed.process(f));
        assert!(near - far > 20., "{near} {far}");
        let mut feed = Crossfeed::new(RATE);
        for _ in 0..48_000 {
            feed.process([0.5, 0.5]);
        }
        assert!((feed.process([0.5, 0.5])[0] - 0.5).abs() < 1e-3);
    }
}
