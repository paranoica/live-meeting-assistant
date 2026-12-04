//! Live speaker diarization through the out-of-process `lma-diar` sidecar (parakeet-rs
//! Sortformer). The sidecar links its own onnxruntime, which cannot share a process with
//! sherpa, so it runs as a child. This module owns the rolling window of the other side's
//! audio, feeds each window to the child for segmentation, then keeps speaker identity across
//! windows with a titanet voice embedding so a speaker who returns after a pause keeps the same
//! number instead of being counted again. Sortformer answers "which stretches are one voice in
//! this window"; the embedding answers "which call-wide speaker is that voice".

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use anyhow::Context;

use crate::audio::SAMPLE_RATE;
use crate::transcript::{VoiceSpan, VoiceTag};
use crate::voices::Print;

const RATE: u64 = SAMPLE_RATE as u64;

// Seconds of the other side's timeline the sidecar sees at once. Long enough that both sides of
// a two-person call fall inside one window; a 30 s window diarizes in well under a second.
pub const WINDOW_SECS: u64 = 30;
const WINDOW: usize = (WINDOW_SECS * RATE) as usize;

const MAX_VOICES: usize = crate::voices::MAX_VOICES;

// Cosine bar for calling two voice embeddings the same speaker. titanet puts same-speaker pairs
// around 0.64 and different speakers below 0.40 (see voices::bench_voices), so 0.45 separates
// them with room for a same-speaker dip.
const SAME_VOICE: f32 = 0.45;

// A diarized stretch in window-sample coordinates with the local speaker that holds it.
type Seg = (u64, u64, usize);

fn unit(v: &[f32]) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n == 0.0 { v.to_vec() } else { v.iter().map(|x| x / n).collect() }
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

// The rolling reconstruction of the other side's audio: utterances dropped at their real time,
// gaps filled with silence, trimmed to the last WINDOW samples.
#[derive(Default)]
pub struct Timeline {
    buf: VecDeque<f32>,
    base: u64,
    end: u64,
}

impl Timeline {
    // Drop an utterance that starts at `at_sample` on the timeline. Returns the window to
    // diarize and the utterance's span inside that window, in window-sample coordinates.
    fn place(&mut self, at_sample: u64, audio: &[f32]) -> (Vec<f32>, (u64, u64)) {
        let gap = at_sample.saturating_sub(self.end).min(WINDOW as u64);
        self.buf.extend(std::iter::repeat_n(0.0, gap as usize));
        self.end += gap;
        let span_start = self.end;
        self.buf.extend(audio.iter().copied());
        self.end += audio.len() as u64;
        let span_end = self.end;

        let over = self.buf.len().saturating_sub(WINDOW);
        self.buf.drain(..over);
        self.base = self.end - self.buf.len() as u64;
        let span = (span_start.saturating_sub(self.base), span_end.saturating_sub(self.base));
        (self.buf.iter().copied().collect(), span)
    }
}

// Every sample the given local speaker holds in the window, concatenated, so the embedding sees
// that speaker only and as much of them as the window has.
fn speaker_audio(window: &[f32], segs: &[Seg], local: usize) -> Vec<f32> {
    let mut out = Vec::new();
    for &(s, e, spk) in segs {
        if spk == local {
            let s = (s as usize).min(window.len());
            let e = (e as usize).min(window.len());
            if s < e {
                out.extend_from_slice(&window[s..e]);
            }
        }
    }
    out
}

// Call-wide speaker identities as running mean voice embeddings; the index is the speaker number.
#[derive(Default)]
pub struct Ident {
    known: Vec<(Vec<f32>, usize)>,
}

impl Ident {
    // The speaker this embedding belongs to: the closest known voice above the bar, else a new
    // one (capped, like the titanet path, so a noisy call cannot invent endless speakers).
    fn place(&mut self, print: &[f32]) -> usize {
        let print = unit(print);
        let best = self
            .known
            .iter()
            .enumerate()
            .map(|(i, (c, _))| (i, cosine(c, &print)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            Some((i, score)) if score >= SAME_VOICE || self.known.len() >= MAX_VOICES => {
                let (c, n) = &mut self.known[i];
                *n += 1;
                let w = 1.0 / *n as f32;
                for (a, b) in c.iter_mut().zip(&print) {
                    *a += (b - *a) * w;
                }
                *c = unit(c);
                i
            }
            _ => {
                self.known.push((print, 1));
                self.known.len() - 1
            }
        }
    }
}

// Timeline plus the identity table: the per-call state the lane keeps for the length of a run.
// `last` is the number of whoever spoke most recently, so an utterance too short to embed keeps
// that speaker instead of coming out unlabelled, as the titanet path does.
#[derive(Default)]
pub struct DiarState {
    timeline: Timeline,
    ident: Ident,
    last: Option<u8>,
}

// The child process and its pipes.
pub struct Sidecar {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

#[derive(serde::Deserialize)]
struct Row {
    s: u64,
    e: u64,
    spk: usize,
}

impl Sidecar {
    pub fn spawn(bin: &Path, model: &Path) -> anyhow::Result<Self> {
        let mut child = Command::new(bin)
            .arg("--serve")
            .arg(model)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| anyhow::anyhow!("start {}: {e}", bin.display()))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Self { child, stdin, stdout })
    }

    fn diarize(&mut self, window: &[f32]) -> anyhow::Result<Vec<Seg>> {
        let n = u32::try_from(window.len()).context("window too long")?;
        self.stdin.write_all(&n.to_le_bytes())?;
        let mut bytes = Vec::with_capacity(window.len() * 4);
        for s in window {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        self.stdin.write_all(&bytes)?;
        self.stdin.flush()?;

        let mut line = String::new();
        if self.stdout.read_line(&mut line)? == 0 {
            anyhow::bail!("diar sidecar closed its output");
        }
        let rows: Vec<Row> = serde_json::from_str(line.trim())?;
        Ok(rows.into_iter().map(|r| (r.s, r.e, r.spk)).collect())
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// One utterance in; the call-wide voice (or voices) that hold it. `Whole` for a single speaker,
// `Turns` when Sortformer heard the floor change hands inside the one utterance, so the caller
// can split it into a line per speaker. Falls back to the last speaker, whole, when the window
// yields nothing to go on.
pub fn tag(
    state: &mut DiarState,
    sidecar: &mut Sidecar,
    embedder: &dyn Print,
    at_sample: u64,
    audio: &[f32],
) -> anyhow::Result<Option<VoiceTag>> {
    let (window, span) = state.timeline.place(at_sample, audio);
    let segs = sidecar.diarize(&window)?;

    // local speaker stretches that fall inside this utterance, in time order
    let mut turns: Vec<Seg> = segs
        .iter()
        .filter_map(|&(s, e, spk)| {
            let s = s.max(span.0);
            let e = e.min(span.1);
            (s < e).then_some((s, e, spk))
        })
        .collect();
    turns.sort_by_key(|&(s, _, _)| s);
    if turns.is_empty() {
        return Ok(state.last.map(VoiceTag::Whole));
    }

    // resolve each distinct local speaker to its call-wide number from its whole-window voice
    let mut global: std::collections::BTreeMap<usize, u8> = std::collections::BTreeMap::new();
    for &(_, _, spk) in &turns {
        if global.contains_key(&spk) {
            continue;
        }
        if let Some(print) = embedder.print(&speaker_audio(&window, &segs, spk))
            && let Ok(v) = u8::try_from(state.ident.place(&print) + 1)
        {
            global.insert(spk, v);
        }
    }
    if global.is_empty() {
        return Ok(state.last.map(VoiceTag::Whole));
    }

    // utterance-relative seconds, adjacent same-voice stretches merged
    let rate = RATE as f32;
    let mut spans: Vec<VoiceSpan> = Vec::new();
    for (s, e, spk) in turns {
        let Some(&voice) = global.get(&spk) else { continue };
        let start = (s - span.0) as f32 / rate;
        let end = (e - span.0) as f32 / rate;
        match spans.last_mut() {
            Some(last) if last.voice == voice => last.end = end,
            _ => spans.push(VoiceSpan { start, end, voice }),
        }
    }

    // the voice holding the most of the utterance is the fallback for the next one
    let mut held: std::collections::BTreeMap<u8, f32> = std::collections::BTreeMap::new();
    for s in &spans {
        *held.entry(s.voice).or_default() += s.end - s.start;
    }
    state.last = held.iter().max_by(|a, b| a.1.total_cmp(b.1)).map(|(&v, _)| v).or(state.last);

    Ok(Some(match spans.as_slice() {
        [] => return Ok(state.last.map(VoiceTag::Whole)),
        [one] => VoiceTag::Whole(one.voice),
        _ if held.len() == 1 => VoiceTag::Whole(spans[0].voice),
        _ => VoiceTag::Turns(spans),
    }))
}

pub const MODEL: &str = "nemotron3_diar_v3.onnx";

// The sidecar binary, its Sortformer model, and the titanet voice model, when live diarization
// is on and all three are present; None falls the caller back to the titanet voice prints.
pub fn paths(
    cfg: &crate::config::SttConfig,
) -> Option<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf)> {
    if !cfg.diar {
        return None;
    }
    let data = crate::config::Config::data_dir();
    let model = cfg.diar_model.clone().unwrap_or_else(|| data.join("models").join(MODEL));
    let bin = cfg.diar_bin.clone().unwrap_or_else(|| data.join("parakeet-diar"));
    let titanet = data.join("models").join(crate::voices::MODEL);
    (model.exists() && bin.exists() && titanet.exists()).then_some((bin, model, titanet))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_places_utterances_at_their_time_and_keeps_only_the_tail() {
        let mut tl = Timeline::default();
        let (_, span) = tl.place(0, &[0.1, 0.2, 0.3]);
        assert_eq!(span, (0, 3), "the first utterance sits at the start");

        // a 1 s gap then a 2-sample utterance: silence fills the gap, the span follows it
        let (w, span) = tl.place(RATE + 3, &[0.4, 0.5]);
        assert_eq!(span, (RATE + 3, RATE + 5), "window coordinates, nothing trimmed yet");
        assert_eq!(w.len() as u64, RATE + 5);
        assert_eq!(&w[..3], &[0.1, 0.2, 0.3]);
        assert_eq!(w[3], 0.0, "the gap is silence");
        assert_eq!(&w[w.len() - 2..], &[0.4, 0.5]);
    }

    #[test]
    fn a_window_never_grows_past_the_limit_and_the_span_follows_the_trim() {
        let mut tl = Timeline::default();
        let big = vec![0.5f32; WINDOW + 100];
        let (w, span) = tl.place(0, &big);
        assert_eq!(w.len(), WINDOW, "trimmed to the window");
        // the utterance started 100 samples before the trimmed front, clamped to 0
        assert_eq!(span, (0, WINDOW as u64));
    }

    #[test]
    fn speaker_audio_gathers_only_that_speaker_across_the_window() {
        let window: Vec<f32> = (0..10).map(|i| i as f32).collect();
        let segs = vec![(0, 2, 0), (2, 5, 1), (5, 7, 0)];
        assert_eq!(speaker_audio(&window, &segs, 0), vec![0.0, 1.0, 5.0, 6.0]);
        assert_eq!(speaker_audio(&window, &segs, 1), vec![2.0, 3.0, 4.0]);
        let reversed = vec![(5u64, 3u64, 0usize)];
        assert!(speaker_audio(&window, &reversed, 0).is_empty(), "a start past the end is skipped");
    }

    #[test]
    fn the_same_voice_keeps_its_number_a_different_voice_gets_a_new_one() {
        let mut id = Ident::default();
        assert_eq!(id.place(&[1.0, 0.0]), 0, "first voice is 0");
        assert_eq!(id.place(&[0.95, 0.05]), 0, "near the first centroid, same number");
        assert_eq!(id.place(&[0.0, 1.0]), 1, "orthogonal voice is a new number");
        assert_eq!(id.place(&[0.9, 0.1]), 0, "the first voice returns to its number");
        assert_eq!(id.place(&[0.05, 1.0]), 1, "the second voice too");
    }

    #[test]
    fn a_returning_voice_is_not_counted_again_even_after_others_spoke() {
        // the exact failure of the time-overlap approach: a speaker silent for a while still
        // keeps its number because identity is by voice, not by overlapping the last window.
        let mut id = Ident::default();
        assert_eq!(id.place(&[1.0, 0.0, 0.0]), 0);
        for _ in 0..5 {
            assert_eq!(id.place(&[0.0, 1.0, 0.0]), 1, "a different speaker holds the floor");
        }
        assert_eq!(id.place(&[0.98, 0.0, 0.02]), 0, "the first speaker returns as 0, not a new id");
    }

    #[test]
    fn a_crowded_call_reuses_the_closest_voice_rather_than_passing_the_cap() {
        let mut id = Ident::default();
        for i in 0..MAX_VOICES {
            let mut e = vec![0.0; MAX_VOICES + 1];
            e[i] = 1.0;
            assert_eq!(id.place(&e), i);
        }
        let mut ninth = vec![0.0; MAX_VOICES + 1];
        ninth[MAX_VOICES] = 1.0;
        ninth[0] = 0.1;
        assert_eq!(id.place(&ninth), 0, "no ninth voice; the closest known one is reused");
    }

    #[test]
    #[ignore = "needs the lma-diar binary, the Nemotron-3 model and the titanet model"]
    fn live_a_two_person_call_with_pauses_stays_two_voices() {
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let bin = home.join(".cache/lma-build/parakeet/release/parakeet-diar");
        let model = home.join("lma-bench/models/parakeet-diar/nemotron3_diar_v3.onnx");
        let titanet = crate::config::Config::data_dir().join("models").join(crate::voices::MODEL);
        let silero = crate::config::Config::data_dir().join("models/silero_vad.onnx");
        if ![&bin, &model, &titanet, &silero].iter().all(|p| p.exists()) {
            return eprintln!("assets missing, skipped");
        }
        let audio = crate::bench::read_wav(
            &std::fs::read(home.join("lma-bench/clips/c2_michael.wav")).unwrap(),
        )
        .unwrap();
        // the real live condition: VAD-cut utterances with the gaps between them, not one
        // continuous block, so a speaker who falls quiet really does leave the recent window.
        let mut cut = crate::audio::Cutter::new(-45.0, Some(&silero));
        let mut utts: Vec<_> = audio.chunks(320).flat_map(|c| cut.push(c)).collect();
        utts.extend(cut.flush());

        let embedder = crate::voices::load(&titanet).expect("titanet loads");
        let mut side = Sidecar::spawn(&bin, &model).unwrap();
        let mut state = DiarState::default();
        let mut seq = Vec::new();
        let mut distinct: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
        for u in &utts {
            let tag = tag(&mut state, &mut side, embedder.as_ref(), u.start, &u.audio).unwrap();
            match &tag {
                Some(VoiceTag::Whole(v)) => {
                    distinct.insert(*v);
                }
                Some(VoiceTag::Turns(spans)) => {
                    distinct.extend(spans.iter().map(|s| s.voice));
                }
                None => {}
            }
            seq.push(tag);
        }
        eprintln!("voice sequence {seq:?}");
        assert!(
            distinct.len() <= 2,
            "a two-person call must not splinter into more voices: {distinct:?}"
        );
    }
}
