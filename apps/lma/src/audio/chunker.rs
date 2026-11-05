//! Cuts the mixed stream into fixed windows for the transcriber.

#[derive(Debug)]
pub struct Chunker {
    window: usize,
    buf: Vec<f32>,
}

impl Chunker {
    /// `window` is the chunk length in samples; zero is treated as one.
    pub fn new(window: usize) -> Self {
        let window = window.max(1);
        Self { window, buf: Vec::with_capacity(window) }
    }

    /// Adds samples and returns every full window they complete, oldest first.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Vec<f32>> {
        let mut out = Vec::new();
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (self.window - self.buf.len()).min(rest.len());
            self.buf.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.buf.len() == self.window {
                out.push(std::mem::replace(&mut self.buf, Vec::with_capacity(self.window)));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| i as f32).collect()
    }

    #[test]
    fn empty_push_yields_nothing() {
        assert!(Chunker::new(4).push(&[]).is_empty());
    }

    #[test]
    fn exactly_one_window() {
        let out = Chunker::new(4).push(&ramp(4));
        assert_eq!(out, vec![ramp(4)]);
    }

    #[test]
    fn one_past_a_window_keeps_the_extra_sample() {
        let mut c = Chunker::new(4);
        let out = c.push(&ramp(5));
        assert_eq!(out.len(), 1);
        assert_eq!(c.buf, vec![4.0]);
    }

    #[test]
    fn many_small_blocks_form_windows_in_order() {
        let mut c = Chunker::new(3);
        let mut got = Vec::new();
        for s in ramp(10) {
            got.extend(c.push(&[s]));
        }
        assert_eq!(got, vec![vec![0.0, 1.0, 2.0], vec![3.0, 4.0, 5.0], vec![6.0, 7.0, 8.0]]);
        assert_eq!(c.buf, vec![9.0]);
    }

    #[test]
    fn one_big_block_spanning_several_windows() {
        let out = Chunker::new(2).push(&ramp(6));
        assert_eq!(out.len(), 3);
        assert_eq!(out[2], vec![4.0, 5.0]);
    }

    #[test]
    fn zero_window_does_not_loop_forever() {
        assert_eq!(Chunker::new(0).push(&[1.0, 2.0]).len(), 2);
    }
}
