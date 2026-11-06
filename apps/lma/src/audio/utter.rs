//! Cuts one live stream into utterances by loudness: speech starts after a few loud frames
//! and ends after a pause, so each piece goes to the recogniser as one phrase.

/// 30 ms at 16 kHz.
const FRAME: usize = 480;
/// Loud frames in a row that start an utterance (90 ms).
const START_FRAMES: usize = 3;
/// Frames kept from before the start, so the first syllable is not cut (300 ms).
const PRE_ROLL: usize = 10;
/// Quiet frames that end an utterance (600 ms).
const END_FRAMES: usize = 20;
/// Quiet frames kept at the end (210 ms).
const TAIL: usize = 7;
/// Longer speech is cut here and goes on as the next utterance (15 s).
const MAX_FRAMES: usize = 500;
/// Utterances with less speech than this are clicks or coughs (300 ms).
const MIN_SPEECH: usize = 10;

#[derive(Debug, Clone, PartialEq)]
pub struct Utterance {
    /// Where it starts, in samples since the stream began.
    pub start: u64,
    pub audio: Vec<f32>,
}

#[derive(Debug)]
pub struct Utterer {
    threshold_dbfs: f32,
    /// Samples not yet a whole frame.
    partial: Vec<f32>,
    /// Frames seen so far; the clock for `Utterance::start`.
    frames: u64,
    /// Recent quiet frames before an utterance, at most `PRE_ROLL + START_FRAMES`.
    before: std::collections::VecDeque<Vec<f32>>,
    loud_run: usize,
    current: Option<Current>,
}

#[derive(Debug)]
struct Current {
    start_frame: u64,
    frames: Vec<Vec<f32>>,
    quiet_run: usize,
    speech: usize,
}

impl Utterer {
    pub fn new(threshold_dbfs: f32) -> Self {
        Self {
            threshold_dbfs,
            partial: Vec::new(),
            frames: 0,
            before: std::collections::VecDeque::new(),
            loud_run: 0,
            current: None,
        }
    }

    /// Feeds samples; returns the utterances that ended in them.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Utterance> {
        let mut out = Vec::new();
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (FRAME - self.partial.len()).min(rest.len());
            self.partial.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.partial.len() == FRAME {
                let frame = std::mem::replace(&mut self.partial, Vec::with_capacity(FRAME));
                self.frame(frame, &mut out);
            }
        }
        out
    }

    /// Ends the utterance in progress now, without waiting for the pause, so a Hint can use
    /// what was just said. Too little speech gives nothing.
    pub fn flush(&mut self) -> Option<Utterance> {
        let done = self.current.take()?;
        self.loud_run = 0;
        (done.speech >= MIN_SPEECH).then(|| Utterance {
            start: done.start_frame * FRAME as u64,
            audio: done.frames.concat(),
        })
    }

    fn frame(&mut self, frame: Vec<f32>, out: &mut Vec<Utterance>) {
        let index = self.frames;
        self.frames += 1;
        let loud = crate::stt::dbfs(&frame) >= self.threshold_dbfs;
        let Some(cur) = self.current.as_mut() else {
            self.before.push_back(frame);
            if self.before.len() > PRE_ROLL + START_FRAMES {
                self.before.pop_front();
            }
            self.loud_run = if loud { self.loud_run + 1 } else { 0 };
            if self.loud_run >= START_FRAMES {
                let frames: Vec<Vec<f32>> = self.before.drain(..).collect();
                let start_frame = index + 1 - frames.len() as u64;
                self.current =
                    Some(Current { start_frame, frames, quiet_run: 0, speech: self.loud_run });
                self.loud_run = 0;
            }
            return;
        };
        cur.frames.push(frame);
        if loud {
            cur.quiet_run = 0;
            cur.speech += 1;
        } else {
            cur.quiet_run += 1;
        }
        if cur.quiet_run >= END_FRAMES {
            let mut done = self.current.take().expect("an utterance is open");
            // After a 15 s cut the pause may have begun before the cut.
            let quiet_here = (done.quiet_run - TAIL).min(done.frames.len());
            let keep = done.frames.len() - quiet_here;
            let dropped = done.frames.split_off(keep);
            // The pause after it is what comes before the next one.
            self.before = dropped.into_iter().rev().take(PRE_ROLL).rev().collect();
            if done.speech >= MIN_SPEECH {
                out.push(Utterance {
                    start: done.start_frame * FRAME as u64,
                    audio: done.frames.concat(),
                });
            }
        } else if cur.frames.len() >= MAX_FRAMES {
            let start = cur.start_frame;
            let frames = std::mem::take(&mut cur.frames);
            cur.start_frame = start + frames.len() as u64;
            // What follows a cut in mid-speech is the same speech, however short; a cut in a
            // pause starts over, and the pause may well end the utterance with nothing in it.
            cur.speech = if cur.quiet_run == 0 { MIN_SPEECH } else { 0 };
            out.push(Utterance { start: start * FRAME as u64, audio: frames.concat() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: usize = 16_000;

    fn tone(secs: f32) -> Vec<f32> {
        (0..(secs * SEC as f32) as usize).map(|i| 0.1 * (i as f32 * 0.07).sin()).collect()
    }

    fn quiet(secs: f32) -> Vec<f32> {
        vec![0.0001; (secs * SEC as f32) as usize]
    }

    fn feed(u: &mut Utterer, parts: &[Vec<f32>]) -> Vec<Utterance> {
        parts.iter().flat_map(|p| u.push(p)).collect()
    }

    fn secs(u: &Utterance) -> f32 {
        u.audio.len() as f32 / SEC as f32
    }

    #[test]
    fn silence_gives_nothing() {
        let mut u = Utterer::new(-45.0);
        assert!(feed(&mut u, &[quiet(5.0)]).is_empty());
    }

    #[test]
    fn a_phrase_is_cut_after_a_pause_with_some_room_around_it() {
        let mut u = Utterer::new(-45.0);
        assert!(
            feed(&mut u, &[quiet(1.0), tone(1.0), quiet(0.5)]).is_empty(),
            "the pause is not over yet"
        );
        let out = u.push(&quiet(0.2));
        assert_eq!(out.len(), 1);
        // 1 s of speech, 0.3 s before it, 0.21 s after.
        assert!((secs(&out[0]) - 1.51).abs() < 0.04, "{}", secs(&out[0]));
        let start = out[0].start as f32 / SEC as f32;
        assert!((start - 0.7).abs() < 0.04, "starts 300 ms before the speech: {start}");
    }

    #[test]
    fn clicks_are_dropped() {
        let mut u = Utterer::new(-45.0);
        assert!(feed(&mut u, &[quiet(1.0), tone(0.15), quiet(2.0)]).is_empty());
    }

    #[test]
    fn a_short_pause_does_not_split_a_phrase_and_a_long_one_does() {
        let mut u = Utterer::new(-45.0);
        let out = feed(&mut u, &[tone(1.0), quiet(0.3), tone(1.0), quiet(1.0)]);
        assert_eq!(out.len(), 1);
        let out = feed(&mut u, &[tone(1.0), quiet(1.0), tone(1.0), quiet(1.0)]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn long_speech_is_cut_at_fifteen_seconds_and_goes_on() {
        let mut u = Utterer::new(-45.0);
        let out = feed(&mut u, &[tone(20.0)]);
        assert_eq!(out.len(), 1, "the first 15 s come out without waiting for a pause");
        assert!((secs(&out[0]) - 15.0).abs() < 0.04, "{}", secs(&out[0]));
        let rest = u.push(&quiet(1.0));
        assert_eq!(rest.len(), 1);
        assert!((secs(&rest[0]) - 5.21).abs() < 0.04, "{}", secs(&rest[0]));
        assert_eq!(rest[0].start, out[0].start + out[0].audio.len() as u64);
    }

    #[test]
    fn the_short_end_of_a_cut_phrase_is_kept() {
        let mut u = Utterer::new(-45.0);
        let out = feed(&mut u, &[tone(15.2), quiet(1.0)]);
        assert_eq!(out.len(), 2, "the last 0.2 s is the end of a word, not a click");
    }

    #[test]
    fn a_cut_inside_a_pause_between_words_does_not_break() {
        let mut u = Utterer::new(-45.0);
        // Speech up to just before the 15 s cut, then a pause that runs over it.
        let out = feed(&mut u, &[tone(14.6), quiet(2.0), tone(1.0), quiet(1.0)]);
        assert!(out.len() >= 2, "{}", out.len());
        assert!((secs(out.last().unwrap()) - 1.51).abs() < 0.05, "the next phrase comes whole");
    }

    #[test]
    fn a_flush_ends_the_phrase_at_once() {
        let mut u = Utterer::new(-45.0);
        assert!(feed(&mut u, &[quiet(0.5), tone(1.0), quiet(0.2)]).is_empty());
        let now = u.flush().expect("the phrase so far");
        assert!(
            (secs(&now) - 1.5).abs() < 0.04,
            "pre-roll, speech and the quiet so far: {}",
            secs(&now)
        );
        assert!(u.flush().is_none(), "nothing left");
        assert!(u.push(&quiet(1.0)).is_empty(), "and the pause after it adds nothing");
        let next = feed(&mut u, &[tone(1.0), quiet(1.0)]);
        assert_eq!(next.len(), 1, "the next phrase is cut as usual");
    }

    #[test]
    fn a_flush_in_silence_or_on_a_click_gives_nothing() {
        let mut u = Utterer::new(-45.0);
        u.push(&quiet(1.0));
        assert!(u.flush().is_none());
        u.push(&tone(0.15));
        assert!(u.flush().is_none(), "a click is not a phrase");
    }

    #[test]
    fn block_sizes_do_not_matter() {
        let signal = [quiet(0.5), tone(1.2), quiet(0.9), tone(0.6), quiet(1.0)].concat();
        let whole = Utterer::new(-45.0).push(&signal);
        let mut u = Utterer::new(-45.0);
        let pieces: Vec<Utterance> = signal.chunks(333).flat_map(|c| u.push(c)).collect();
        assert_eq!(whole.len(), 2);
        assert_eq!(pieces, whole);
    }

    #[test]
    fn the_threshold_decides_what_is_speech() {
        let soft: Vec<f32> = tone(1.0).iter().map(|s| s * 0.01).collect();
        let mut strict = Utterer::new(-45.0);
        assert!(feed(&mut strict, &[soft.clone(), quiet(1.0)]).is_empty());
        let mut lenient = Utterer::new(-70.0);
        assert_eq!(feed(&mut lenient, &[soft, quiet(1.0)]).len(), 1);
    }
}
