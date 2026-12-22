const CROSSINGS: f64 = 16.0;
const PASS: f64 = 0.92;

pub struct Resampler {
    step: f64,
    cut: f64,
    half: f64,
    held: Vec<f32>,
    at: f64,
}

impl Resampler {
    pub fn new(from: f64, to: f64) -> Self {
        let step = from / to;
        let cut = PASS * (to / from).min(1.0);
        let half = CROSSINGS / cut;
        let lead = half.ceil() as usize;
        Self { step, cut, half, held: vec![0.0; lead], at: lead as f64 }
    }

    pub fn push(&mut self, input: &[f32]) -> Vec<f32> {
        self.held.extend_from_slice(input);
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 1);
        while self.at + self.half < self.held.len() as f64 {
            out.push(self.value());
            self.at += self.step;
        }
        let done = ((self.at - self.half).floor().max(0.0) as usize).min(self.held.len());
        self.held.drain(..done);
        self.at -= done as f64;
        out
    }

    fn value(&self) -> f32 {
        let first = (self.at - self.half).ceil().max(0.0) as usize;
        let last = (self.at + self.half).floor() as usize;
        let (mut sum, mut weights) = (0.0f64, 0.0f64);
        for (i, s) in self.held[first..=last].iter().enumerate() {
            let d = (first + i) as f64 - self.at;
            let x = std::f64::consts::PI * d * self.cut;
            let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
            let w = sinc * (0.5 + 0.5 * (std::f64::consts::PI * d / self.half).cos());
            sum += w * f64::from(*s);
            weights += w;
        }
        (sum / weights) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, rate: f64, secs: f64) -> Vec<f32> {
        (0..(rate * secs) as usize)
            .map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / rate).sin() as f32)
            .collect()
    }

    fn loudness(x: &[f32]) -> f32 {
        let mid = &x[x.len() / 4..x.len() * 3 / 4];
        (mid.iter().map(|s| s * s).sum::<f32>() / mid.len() as f32).sqrt()
    }

    #[test]
    fn a_second_in_is_a_second_out_at_any_device_rate() {
        for rate in [8_000.0, 16_000.0, 44_100.0, 48_000.0, 96_000.0] {
            let n = Resampler::new(rate, 16_000.0).push(&tone(440.0, rate, 1.0)).len();
            assert!((15_950..=16_000).contains(&n), "{rate} Hz gives {n}");
        }
    }

    #[test]
    fn speech_passes_and_what_16_khz_cannot_hold_does_not_fold_back() {
        let through =
            |hz| loudness(&Resampler::new(48_000.0, 16_000.0).push(&tone(hz, 48_000.0, 0.5)));
        for hz in [200.0, 1_000.0, 3_000.0, 6_000.0] {
            assert!((through(hz) - 0.707).abs() < 0.02, "{hz} Hz comes out at {}", through(hz));
        }
        for hz in [9_000.0, 12_000.0, 15_000.0, 20_000.0] {
            assert!(through(hz) < 0.01, "{hz} Hz leaks at {}", through(hz));
        }
    }

    #[test]
    fn the_tone_keeps_its_shape() {
        let out = Resampler::new(48_000.0, 16_000.0).push(&tone(1_000.0, 48_000.0, 0.5));
        let want = tone(1_000.0, 16_000.0, 0.5);
        for (i, (a, b)) in out.iter().zip(&want).enumerate().skip(100) {
            assert!((a - b).abs() < 0.01, "sample {i}: {a} against {b}");
        }
    }

    #[test]
    fn block_edges_do_not_matter() {
        let input = tone(700.0, 44_100.0, 0.5);
        let whole = Resampler::new(44_100.0, 16_000.0).push(&input);
        let mut r = Resampler::new(44_100.0, 16_000.0);
        let mut parts = Vec::new();
        for block in input.chunks(37) {
            parts.extend(r.push(block));
        }
        parts.extend(r.push(&[]));
        assert_eq!(whole.len(), parts.len());
        assert!(whole.iter().zip(&parts).all(|(a, b)| (a - b).abs() < 1e-4));
        assert!(r.held.len() < 400, "{} samples held", r.held.len());
    }
}
