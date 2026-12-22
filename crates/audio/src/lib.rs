//! Playback and frequency response of the ten-band equalizer.

pub mod cue;
mod headphones;
mod mp4;
mod opus;
mod player;
mod spectrum;
mod speed;
mod waveform;

pub use headphones::Correction;
pub use player::{Device, Player, Prepared, Program, Speaker, devices, loudness, open_file};
pub use waveform::{WAVEFORM, waveform};

use std::f64::consts::{LN_2, TAU};

pub const EQ_HZ: [f64; 10] = [
    31.25, 62.5, 125., 250., 500., 1000., 2000., 4000., 8000., 16000.,
];

// Share coefficients between the plot and the audio path.
fn band(center: f64, gain: f32, rate: f64) -> Option<(f64, f64, f64)> {
    if center >= rate / 2.0 || gain == 0.0 {
        return None;
    }
    let omega = TAU * center / rate;
    let (sin, cos) = omega.sin_cos();
    let alpha = sin * (LN_2 * 0.5 * omega / sin).sinh();
    let a = 10_f64.powf(f64::from(gain) / 40.0);
    alpha.is_finite().then_some((cos, alpha * a, alpha / a))
}

/// Combined response in dB excluding preamp gain. Each band spans one octave.
/// Peaking EQ from https://www.w3.org/TR/audio-eq-cookbook/ at z = exp(jω).
pub fn response_db(bands: &[f32; 10], hz: f64, sample_rate: f64) -> f64 {
    let (sin, cos) = (TAU * hz / sample_rate).sin_cos();
    let mut db = 0.0;
    for (center, &gain) in EQ_HZ.into_iter().zip(bands) {
        if let Some((c, num, den)) = band(center, gain, sample_rate) {
            let power = |alpha: f64| (cos - c).powi(2) + (sin * alpha).powi(2);
            db += 10.0 * (power(num) / power(den)).log10();
        }
    }
    db
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_center_gain_and_nyquist() {
        for (i, hz) in EQ_HZ.into_iter().enumerate() {
            let mut bands = [0.; 10];
            assert_eq!(response_db(&bands, hz, 48_000.), 0.);
            bands[i] = -3.5;
            assert!((response_db(&bands, hz, 48_000.) + 3.5).abs() < 1e-9);
            assert_eq!(response_db(&bands, hz, hz * 2.), 0.);
        }
    }
}
