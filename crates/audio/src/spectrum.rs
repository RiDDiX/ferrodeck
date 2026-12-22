use std::sync::LazyLock;
use std::time::{Duration, Instant};
use symphonia_core::dsp::{complex::Complex, fft::Fft};

const SIZE: usize = 1024;
const HOP: usize = SIZE / 2;
static FFT: LazyLock<Fft> = LazyLock::new(|| Fft::new(SIZE));
static HANN: LazyLock<[f32; SIZE]> = LazyLock::new(|| {
    std::array::from_fn(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos())
});

/// Collects everything played between two requests, until nobody asks any more.
#[derive(Default)]
pub(crate) struct Capture {
    samples: Vec<[f32; 2]>,
    requested: Option<Instant>,
    generation: u32,
}

impl Capture {
    pub fn pending(&self, generation: u32) -> bool {
        self.generation == generation
            && self
                .requested
                .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
    }

    pub fn push(&mut self, frame: [f32; 2]) {
        self.samples.push(frame);
    }

    pub fn request(&mut self, generation: u32) -> Option<Vec<[f32; 2]>> {
        let fresh = self.pending(generation);
        self.requested = Some(Instant::now());
        self.generation = generation;
        if !fresh {
            self.samples.clear();
        }
        let last = self.samples.len().checked_sub(SIZE)? / HOP * HOP;
        let ready = self.samples[..last + SIZE].to_vec();
        self.samples.drain(..last + HOP);
        Some(ready)
    }
}

/// The loudest moment of each band across overlapping windows.
pub(crate) fn bands(samples: &[[f32; 2]]) -> Vec<f32> {
    let mut levels = vec![0_f32; 24];
    for window in samples.windows(SIZE).step_by(HOP) {
        for (level, new) in levels.iter_mut().zip(analyze(window)) {
            *level = level.max(new);
        }
    }
    levels
}

fn analyze(samples: &[[f32; 2]]) -> [f32; 24] {
    // Packing stereo into one transform preserves even opposite-phase channels.
    let mut bins: [Complex; SIZE] = std::array::from_fn(|i| {
        let [l, r] = samples[i];
        Complex::new(l * HANN[i], r * HANN[i])
    });
    FFT.fft_inplace(&mut bins);
    let power = |c: Complex| c.re * c.re + c.im * c.im;
    let edges: [usize; 25] = [
        1, 2, 3, 4, 5, 6, 8, 10, 13, 16, 20, 25, 32, 40, 50, 64, 80, 100, 128, 160, 200, 256, 320,
        400, 512,
    ];
    std::array::from_fn(|i| {
        let peak = (edges[i]..edges[i + 1])
            .map(|k| power(bins[k]) + power(bins[SIZE - k]))
            .fold(0., f32::max);
        let normalized = peak * (4. / (SIZE * SIZE) as f32);
        (1. + 10. * normalized.log10() / 60.).clamp(0., 1.)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_capture_while_requested_and_discard_on_seek() {
        let mut capture = Capture::default();
        assert!(!capture.pending(0));
        assert!(capture.request(0).is_none());
        assert!(capture.pending(0));
        for _ in 0..SIZE {
            capture.push([1.; 2]);
        }
        assert!(capture.request(1).is_none());
        assert!(!capture.pending(0));
        assert!(capture.pending(1));
        assert!(capture.samples.is_empty());
        capture.requested = Instant::now().checked_sub(Duration::from_secs(1));
        assert!(!capture.pending(1));
    }

    #[test]
    fn a_short_click_is_visible_wherever_it_falls() {
        for at in (0..6000).step_by(97) {
            let mut capture = Capture::default();
            capture.request(0);
            let mut loudest = 0_f32;
            for i in 0..9000 {
                capture.push([if i == at + 1000 { 1. } else { 0. }; 2]);
                if i % 1470 == 1469
                    && let Some(samples) = capture.request(0)
                {
                    loudest = loudest.max(bands(&samples)[12]);
                }
            }
            // A single full-scale sample reaches -48 dB, or -54 dB halfway between windows.
            assert!(loudest > 0.09, "{at}: {loudest}");
        }
    }

    #[test]
    fn stereo_spectrum_distinguishes_pitch_and_silence() {
        assert_eq!(bands(&[[0.; 2]; SIZE]), vec![0.; 24]);
        for (bin, expected) in [(2, 1), (21, 10), (200, 20)] {
            let levels = bands(&std::array::from_fn::<_, SIZE, _>(|i| {
                let v = (std::f32::consts::TAU * (i * bin) as f32 / SIZE as f32).sin();
                [v, -v]
            }));
            assert!(levels[expected] > 0.99);
            assert_eq!(levels.iter().filter(|&&v| v > 0.99).count(), 1);
        }
    }
}
