use std::sync::LazyLock;
use std::time::{Duration, Instant};
use symphonia_core::dsp::{complex::Complex, fft::Fft};

const SIZE: usize = 1024;
static FFT: LazyLock<Fft> = LazyLock::new(|| Fft::new(SIZE));
static HANN: LazyLock<[f32; SIZE]> = LazyLock::new(|| {
    std::array::from_fn(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos())
});

#[derive(Default)]
pub(crate) struct Capture {
    samples: Vec<[f32; 2]>,
    requested: Option<Instant>,
    generation: u32,
}

impl Capture {
    pub fn pending(&self, generation: u32) -> bool {
        self.requested.is_some() && self.generation == generation && self.samples.len() < SIZE
    }

    pub fn push(&mut self, frame: [f32; 2]) {
        if self.samples.len() < SIZE {
            self.samples.push(frame);
        }
    }

    pub fn request(&mut self, generation: u32) -> Option<[[f32; 2]; SIZE]> {
        let fresh = self.generation == generation
            && self
                .requested
                .is_some_and(|t| t.elapsed() < Duration::from_millis(300));
        if fresh && self.samples.len() < SIZE {
            return None;
        }
        let ready = fresh.then(|| self.samples.as_slice().try_into().unwrap());
        self.samples.clear();
        self.samples.reserve(SIZE);
        self.requested = Some(Instant::now());
        self.generation = generation;
        ready
    }
}

pub(crate) fn bands(samples: [[f32; 2]; SIZE]) -> Vec<f32> {
    // Packing stereo into one transform preserves even opposite-phase channels.
    let mut bins: [Complex; SIZE] = std::array::from_fn(|i| {
        let [l, r] = samples[i];
        Complex::new(l * HANN[i], r * HANN[i])
    });
    FFT.fft_inplace(&mut bins);
    let power = |c: Complex| c.re * c.re + c.im * c.im;
    let edges = [
        1, 2, 3, 4, 5, 6, 8, 10, 13, 16, 20, 25, 32, 40, 50, 64, 80, 100, 128, 160, 200, 256, 320,
        400, 512,
    ];
    edges
        .windows(2)
        .map(|pair| {
            let peak = (pair[0]..pair[1])
                .map(|k| power(bins[k]) + power(bins[SIZE - k]))
                .fold(0., f32::max);
            let normalized = peak * (4. / (SIZE * SIZE) as f32);
            (1. + 10. * normalized.log10() / 60.).clamp(0., 1.)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_capture_requested_frames_and_discard_on_seek() {
        let mut capture = Capture::default();
        assert!(!capture.pending(0));
        assert!(capture.request(0).is_none());
        assert!(capture.pending(0));
        for _ in 0..SIZE {
            capture.push([1.; 2]);
        }
        assert!(!capture.pending(0));
        assert!(capture.request(1).is_none());
        assert!(!capture.pending(0));
        assert!(capture.pending(1));
    }

    #[test]
    fn stereo_spectrum_distinguishes_pitch_and_silence() {
        assert_eq!(bands([[0.; 2]; SIZE]), vec![0.; 24]);
        for (bin, expected) in [(2, 1), (21, 10), (200, 20)] {
            let levels = bands(std::array::from_fn(|i| {
                let v = (std::f32::consts::TAU * (i * bin) as f32 / SIZE as f32).sin();
                [v, -v]
            }));
            assert!(levels[expected] > 0.99);
            assert_eq!(levels.iter().filter(|&&v| v > 0.99).count(), 1);
        }
    }
}
