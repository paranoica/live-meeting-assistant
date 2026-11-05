//! Sums the microphone and system streams into one mono signal.
//!
//! The two PipeWire streams tick independently, and the system stream goes quiet entirely
//! while nothing plays (the sink suspends). Samples are therefore mixed only when both sides
//! have them, and one side is padded with silence once it lags by more than `max_lag`.

use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Mic,
    System,
}

/// Each queue is bounded by this many samples (2 s at 16 kHz) or four lag windows, whichever is
/// larger, so a large PipeWire quantum is never cut and a stalled side never grows memory.
const MIN_CAP: usize = 32_000;

#[derive(Debug)]
pub struct Mixer {
    mic: VecDeque<f32>,
    system: VecDeque<f32>,
    /// Samples already released (one side padded with silence), oldest first.
    ready: Vec<f32>,
    max_lag: usize,
    cap: usize,
    /// Set while a side has been padded with silence because the other side had no data.
    idle: [bool; 2],
}

impl Mixer {
    /// `max_lag` is in samples: how far one side may run ahead before the other is treated as
    /// silent.
    pub fn new(max_lag: usize) -> Self {
        Self {
            mic: VecDeque::new(),
            system: VecDeque::new(),
            ready: Vec::new(),
            max_lag,
            cap: (max_lag * 4).max(MIN_CAP),
            idle: [false; 2],
        }
    }

    pub fn push(&mut self, channel: Channel, samples: &[f32]) {
        let idx = match channel {
            Channel::Mic => 0,
            Channel::System => 1,
        };
        if self.idle[idx] {
            // This side comes back after silence: its first block lines up with the newest
            // samples of the other side, so the older backlog there is released unmixed
            // instead of being summed with audio from a different moment.
            self.idle[idx] = false;
            let other = if idx == 0 { &mut self.system } else { &mut self.mic };
            let excess = other.len().saturating_sub(samples.len());
            self.ready.extend(other.drain(..excess).map(|s| s.clamp(-1.0, 1.0)));
        }
        let q = if idx == 0 { &mut self.mic } else { &mut self.system };
        q.extend(samples.iter().copied());
        if q.len() > self.cap {
            let excess = q.len() - self.cap;
            q.drain(..excess);
        }
    }

    /// Returns every sample that is ready, in time order.
    pub fn pop(&mut self) -> Vec<f32> {
        let mut out = std::mem::take(&mut self.ready);
        let both = self.mic.len().min(self.system.len());
        out.extend(
            self.mic
                .drain(..both)
                .zip(self.system.drain(..both))
                .map(|(a, b)| (a + b).clamp(-1.0, 1.0)),
        );
        let lagging = [self.system.is_empty(), self.mic.is_empty()];
        for (i, q) in [&mut self.mic, &mut self.system].into_iter().enumerate() {
            if q.len() > self.max_lag {
                let n = q.len() - self.max_lag;
                out.extend(q.drain(..n).map(|s| s.clamp(-1.0, 1.0)));
                // The side that had nothing is now idle.
                if lagging[i] {
                    self.idle[1 - i] = true;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_present_are_summed_in_order() {
        let mut m = Mixer::new(100);
        m.push(Channel::Mic, &[0.1, 0.2, 0.3]);
        m.push(Channel::System, &[0.5, 0.5]);
        let out = m.pop();
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.6).abs() < 1e-6 && (out[1] - 0.7).abs() < 1e-6);
        m.push(Channel::System, &[0.0]);
        let out = m.pop();
        assert!((out[0] - 0.3).abs() < 1e-6);
    }

    #[test]
    fn silent_system_side_does_not_block_the_mic_past_max_lag() {
        let mut m = Mixer::new(4);
        m.push(Channel::Mic, &[0.1; 4]);
        assert!(m.pop().is_empty(), "within the lag window nothing is released");
        m.push(Channel::Mic, &[0.1]);
        assert_eq!(m.pop().len(), 1, "one past the window releases exactly the excess");
    }

    #[test]
    fn sum_is_clipped_to_unit_range() {
        let mut m = Mixer::new(10);
        m.push(Channel::Mic, &[0.9, -0.9]);
        m.push(Channel::System, &[0.9, -0.9]);
        assert_eq!(m.pop(), vec![1.0, -1.0]);
    }

    #[test]
    fn a_stalled_side_is_bounded() {
        let mut m = Mixer::new(2);
        m.push(Channel::System, &[0.0; 100_000]);
        assert_eq!(m.system.len(), MIN_CAP);
    }

    #[test]
    fn a_tiny_lag_never_cuts_a_large_block() {
        let mut m = Mixer::new(0);
        m.push(Channel::Mic, &[0.25; 8192]);
        assert_eq!(m.pop().len(), 8192, "all samples of a large quantum survive");
    }

    #[test]
    fn system_resuming_after_silence_aligns_with_the_newest_mic_samples() {
        let mut m = Mixer::new(100);
        let mic: Vec<f32> = (0..1000).map(|i| i as f32 / 10_000.0).collect();
        m.push(Channel::Mic, &mic);
        assert_eq!(m.pop().len(), 900, "mic runs ahead of a silent system side");
        m.push(Channel::System, &[0.5; 40]);
        let out = m.pop();
        assert_eq!(out.len(), 100, "no sample is lost");
        // The first 60 are the older mic backlog, unmixed; the last 40 pair the newest mic
        // samples (960..1000) with the system block.
        assert!((out[0] - 0.09).abs() < 1e-6);
        assert!((out[60] - (0.096 + 0.5)).abs() < 1e-6);
        assert!((out[99] - (0.0999 + 0.5)).abs() < 1e-6);
    }

    #[test]
    fn empty_pop_is_empty() {
        assert!(Mixer::new(10).pop().is_empty());
    }
}
