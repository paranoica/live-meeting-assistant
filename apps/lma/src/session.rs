//! The record of one meeting: a folder under `~/.local/share/lma/sessions` holding what was
//! said, the hints, a summary when one is asked for, and the sound when that is on. Lines are
//! written as they come, so a crash loses nothing said before it.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::audio::{Channel, SAMPLE_RATE};
use crate::transcript::Speaker;

pub fn root() -> PathBuf {
    crate::config::Config::data_dir().join("sessions")
}

/// Local time as `2026-11-07_04-57-22`, for folder names that sort by date.
fn stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as libc::time_t;
    // SAFETY: localtime_r writes into the tm we own.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

fn clock(at: Duration) -> String {
    let s = at.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// One channel of sound as 16-bit WAV; the sizes in the header are filled in at the end.
struct Wav {
    out: BufWriter<File>,
    samples: u32,
}

impl Wav {
    fn create(path: &Path) -> std::io::Result<Self> {
        let mut out = BufWriter::new(File::create(path)?);
        out.write_all(&header(0))?;
        Ok(Self { out, samples: 0 })
    }

    fn push(&mut self, samples: &[f32]) -> std::io::Result<()> {
        for s in samples {
            let v = (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            self.out.write_all(&v.to_le_bytes())?;
        }
        self.samples = self.samples.saturating_add(samples.len() as u32);
        Ok(())
    }

    fn finish(mut self) -> std::io::Result<()> {
        self.out.flush()?;
        let mut file = self.out.into_inner().map_err(|e| e.into_error())?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&header(self.samples))?;
        Ok(())
    }
}

/// A WAV header for `samples` 16-bit mono samples at 16 kHz.
fn header(samples: u32) -> [u8; 44] {
    let data = samples.saturating_mul(2);
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&data.saturating_add(36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&1u16.to_le_bytes());
    h[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

pub struct Journal {
    dir: PathBuf,
    written: HashSet<u64>,
    sound: Option<(Wav, Wav)>,
    /// Where on the meeting clock this session began; its times count from here.
    from: Duration,
}

/// Marks the session being recorded, so the settings window does not offer to delete it.
const LIVE: &str = ".live";

impl Journal {
    /// A new session folder under `root`; with `sound`, both channels are recorded too.
    ///
    /// # Errors
    /// When the folder or its files cannot be created.
    pub fn start(root: &Path, sound: bool, from: Duration) -> std::io::Result<Self> {
        // One left by a crash is not live any more.
        for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let _ = std::fs::remove_file(e.path().join(LIVE));
        }
        let mut dir = root.join(stamp());
        // Two sessions in one second, after a quick New conversation.
        for n in 2.. {
            if !dir.exists() {
                break;
            }
            dir = root.join(format!("{}-{n}", stamp()));
        }
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(LIVE), "")?;
        let sound = if sound {
            Some((Wav::create(&dir.join("mic.wav"))?, Wav::create(&dir.join("system.wav"))?))
        } else {
            None
        };
        Ok(Self { dir, written: HashSet::new(), sound, from })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn append(&self, file: &str, text: &str) {
        let wrote = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(file))
            .and_then(|mut f| f.write_all(text.as_bytes()));
        if let Err(e) = wrote {
            tracing::warn!("session {file} not written: {e}");
        }
    }

    /// A line of the meeting in its final words; a line already written is not written again.
    pub fn line(
        &mut self,
        id: u64,
        at: Duration,
        who: Option<Speaker>,
        voice: Option<u8>,
        text: &str,
    ) {
        if text.trim().is_empty() || !self.written.insert(id) {
            return;
        }
        let who = match (who, voice) {
            (Some(Speaker::Me), _) => "Me".to_owned(),
            (Some(Speaker::Them), Some(v)) if v > 1 => format!("Them {v}"),
            (Some(Speaker::Them), _) => "Them".to_owned(),
            (None, _) => "?".to_owned(),
        };
        let at = at.saturating_sub(self.from);
        self.append("transcript.md", &format!("[{}] **{who}:** {}\n\n", clock(at), text.trim()));
    }

    /// A hint or solution as it ended.
    pub fn hint(&self, at: Duration, title: &str, question: Option<&str>, answer: &str) {
        let at = at.saturating_sub(self.from);
        let asked = question.map(|q| format!(": {}", q.trim())).unwrap_or_default();
        self.append(
            "hints.md",
            &format!("## [{}] {title}{asked}\n\n{}\n\n", clock(at), answer.trim()),
        );
    }

    /// `cut`: the meeting was longer than the model could read, so this covers its last part.
    pub fn summary(&self, text: &str, cut: bool) {
        let note = if cut {
            "_The meeting was longer than the model could read; this sums up its last part._\n\n"
        } else {
            ""
        };
        let wrote = std::fs::write(self.dir.join("summary.md"), format!("{note}{}\n", text.trim()));
        if let Err(e) = wrote {
            tracing::warn!("session summary not written: {e}");
        }
    }

    pub fn sound(&mut self, channel: Channel, samples: &[f32]) {
        let Some((mic, system)) = self.sound.as_mut() else { return };
        let wav = match channel {
            Channel::Mic => mic,
            Channel::System => system,
        };
        if let Err(e) = wav.push(samples) {
            tracing::warn!("session sound not written, recording stops: {e}");
            // The headers still get their sizes, so what was written plays.
            if let Some((mic, system)) = self.sound.take() {
                let _ = mic.finish();
                let _ = system.finish();
            }
        }
    }

    /// Closes the sound files; the text files are complete already. A session where nothing
    /// was written leaves no folder behind.
    pub fn finish(self) {
        let mut heard = 0;
        if let Some((mic, system)) = self.sound {
            for wav in [mic, system] {
                heard += wav.samples;
                if let Err(e) = wav.finish() {
                    tracing::warn!("session sound not closed: {e}");
                }
            }
        }
        let _ = std::fs::remove_file(self.dir.join(LIVE));
        let text =
            ["transcript.md", "hints.md", "summary.md"].iter().any(|f| self.dir.join(f).exists());
        // Under a second of sound and no words: nothing worth a place in History.
        if !text && heard < SAMPLE_RATE {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(feature = "whisper")]
/// Whether `dir` has recorded sound to re-transcribe.
pub fn has_sound(dir: &Path) -> bool {
    ["mic.wav", "system.wav"]
        .iter()
        .any(|f| std::fs::metadata(dir.join(f)).is_ok_and(|m| m.len() > 44))
}

#[cfg(feature = "whisper")]
/// Re-recognises the recorded sound of `dir` with Whisper and rewrites `transcript.md` from it,
/// keeping the live one as `transcript.live.md`. `progress` gets 0..=1.
///
/// # Errors
/// When there is no recorded sound, the model does not load (a call may be holding the GPU), or
/// the files cannot be written.
pub fn retranscribe(
    dir: &Path,
    stt: &crate::config::SttConfig,
    mut progress: impl FnMut(f32),
) -> anyhow::Result<()> {
    anyhow::ensure!(has_sound(dir), "no recorded sound in {}", dir.display());
    // Whisper gives the accurate text; its model comes from the speech settings.
    let cfg = crate::config::SttConfig { engine: "whisper".into(), ..stt.clone() };
    let mut engine = crate::stt::engine(&cfg)?;
    let vad = crate::stt::vad_path(stt);
    let cut_channel = |name: &str, who: Speaker| -> Vec<(Duration, Speaker, Vec<f32>)> {
        let Ok(bytes) = std::fs::read(dir.join(name)) else { return Vec::new() };
        let Ok(audio) = crate::bench::read_wav(&bytes) else { return Vec::new() };
        let mut cut = crate::audio::Cutter::new(stt.silence_dbfs, vad.as_deref());
        let mut utts: Vec<_> = audio.chunks(320).flat_map(|c| cut.push(c)).collect();
        utts.extend(cut.flush());
        utts.into_iter()
            .map(|u| {
                let at = Duration::from_secs_f64(u.start as f64 / f64::from(SAMPLE_RATE));
                (at, who, u.audio)
            })
            .collect()
    };
    let mut utts = cut_channel("mic.wav", Speaker::Me);
    utts.extend(cut_channel("system.wav", Speaker::Them));
    utts.sort_by_key(|(at, _, _)| *at);
    let total = utts.len().max(1);
    let mut lines = Vec::new();
    for (i, (at, who, audio)) in utts.into_iter().enumerate() {
        progress(i as f32 / total as f32);
        let text = engine.hear(&audio).map(|h| h.text).unwrap_or_default();
        if !text.trim().is_empty() {
            lines.push((at, who, text));
        }
    }
    progress(1.0);
    write_clean(dir, &lines)
}

#[cfg(feature = "whisper")]
fn write_clean(dir: &Path, lines: &[(Duration, Speaker, String)]) -> anyhow::Result<()> {
    let live = dir.join("transcript.md");
    // The live transcript is kept once, the first time, so a re-run does not lose it.
    if live.exists() && !dir.join("transcript.live.md").exists() {
        std::fs::rename(&live, dir.join("transcript.live.md"))?;
    }
    let mut out = String::from("_Re-transcribed from the recording._\n\n");
    for (at, who, text) in lines {
        let who = match who {
            Speaker::Me => "Me",
            Speaker::Them => "Them",
        };
        out.push_str(&format!("[{}] **{who}:** {}\n\n", clock(*at), text.trim()));
    }
    let tmp = dir.join("transcript.md.tmp");
    std::fs::write(&tmp, out)?;
    std::fs::rename(&tmp, live)?;
    Ok(())
}

/// A session as the settings window lists it./// A session as the settings window lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Past {
    pub name: String,
    pub dir: PathBuf,
    pub bytes: u64,
    pub summary: bool,
    pub sound: bool,
    /// The first line said, to tell sessions apart.
    pub first: String,
    /// Being recorded now.
    pub live: bool,
}

/// The sessions under `root`, newest first.
pub fn list(root: &Path) -> Vec<Past> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<Past> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| {
            let dir = e.path();
            let files: Vec<_> = std::fs::read_dir(&dir).into_iter().flatten().flatten().collect();
            let bytes = files.iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
            let has = |name: &str| files.iter().any(|f| f.file_name() == name);
            let first = std::fs::read_to_string(dir.join("transcript.md"))
                .ok()
                .and_then(|t| t.lines().find(|l| !l.trim().is_empty()).map(str::to_owned))
                .unwrap_or_default();
            Past {
                live: has(LIVE),
                name: e.file_name().to_string_lossy().into_owned(),
                summary: has("summary.md"),
                sound: has("mic.wav") || has("system.wav"),
                dir,
                bytes,
                first,
            }
        })
        .collect();
    out.sort_by(|a, b| b.name.cmp(&a.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lma-session-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_session_keeps_each_final_line_once_with_its_time_and_speaker() {
        let root = scratch("lines");
        let mut j = Journal::start(&root, false, Duration::ZERO).unwrap();
        j.line(1, Duration::from_secs(5), Some(Speaker::Them), None, " Сколько лет с Go? ");
        j.line(2, Duration::from_secs(3671), Some(Speaker::Me), None, "Пять.");
        j.line(1, Duration::from_secs(5), Some(Speaker::Them), Some(1), "Сколько лет с Go?");
        j.line(3, Duration::from_secs(9), Some(Speaker::Them), Some(2), "А с Kafka?");
        j.line(4, Duration::from_secs(9), None, None, "   ");
        let text = std::fs::read_to_string(j.dir().join("transcript.md")).unwrap();
        assert_eq!(
            text,
            "[00:00:05] **Them:** Сколько лет с Go?\n\n[01:01:11] **Me:** Пять.\n\n[00:00:09] **Them 2:** А с Kafka?\n\n"
        );
        j.hint(Duration::from_secs(12), "Hint", Some("А с Kafka?"), "Три года.\n");
        j.summary("Итог: Go пять лет.", false);
        let hints = std::fs::read_to_string(j.dir().join("hints.md")).unwrap();
        assert_eq!(hints, "## [00:00:12] Hint: А с Kafka?\n\nТри года.\n\n");
        let past = list(&root);
        assert_eq!(past.len(), 1);
        assert!(past[0].summary && !past[0].sound);
        assert_eq!(past[0].first, "[00:00:05] **Them:** Сколько лет с Go?");
        j.finish();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recorded_sound_is_a_wav_with_the_right_sizes() {
        let root = scratch("wav");
        let mut j = Journal::start(&root, true, Duration::ZERO).unwrap();
        j.sound(Channel::Mic, &[0.5; 16_000]);
        j.sound(Channel::Mic, &[2.0, -2.0]);
        let dir = j.dir().to_path_buf();
        j.finish();
        let mic = std::fs::read(dir.join("mic.wav")).unwrap();
        assert_eq!(mic.len(), 44 + 16_002 * 2);
        assert_eq!(&mic[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(mic[40..44].try_into().unwrap()), 16_002 * 2);
        assert_eq!(u32::from_le_bytes(mic[24..28].try_into().unwrap()), 16_000);
        assert_eq!(i16::from_le_bytes([mic[44 + 32_000], mic[45 + 32_000]]), i16::MAX, "clipped");
        let back = crate::bench::read_wav(&mic).unwrap();
        assert_eq!(back.len(), 16_002, "reads back as 16 kHz mono");
        let system = std::fs::read(dir.join("system.wav")).unwrap();
        assert_eq!(system.len(), 44, "nothing from the call: an empty but valid file");
        assert!(list(&root)[0].sound && !list(&root)[0].live);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sessions_are_listed_newest_first_and_two_in_a_second_do_not_share_a_folder() {
        let root = scratch("list");
        let a = Journal::start(&root, false, Duration::ZERO).unwrap();
        let b = Journal::start(&root, false, Duration::ZERO).unwrap();
        assert_ne!(a.dir(), b.dir());
        std::fs::create_dir_all(root.join("2020-01-01_00-00-00")).unwrap();
        let names: Vec<_> = list(&root).into_iter().map(|p| p.name).collect();
        assert_eq!(names.len(), 3);
        assert_eq!(names.last().map(String::as_str), Some("2020-01-01_00-00-00"));
        assert!(list(&root.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_session_where_nothing_was_said_leaves_no_folder() {
        let root = scratch("empty");
        let j = Journal::start(&root, false, Duration::ZERO).unwrap();
        let dir = j.dir().to_path_buf();
        j.finish();
        assert!(!dir.exists());
        let j = Journal::start(&root, false, Duration::ZERO).unwrap();
        j.hint(Duration::ZERO, "Hint", None, "a");
        let dir = j.dir().to_path_buf();
        j.finish();
        assert!(dir.exists(), "a hint is worth keeping");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn times_count_from_the_session_start_and_the_live_one_is_marked() {
        let root = scratch("offset");
        let mut j = Journal::start(&root, false, Duration::from_secs(600)).unwrap();
        j.line(1, Duration::from_secs(605), Some(Speaker::Me), None, "да");
        j.hint(Duration::from_secs(700), "Hint", None, "ответ");
        let dir = j.dir().to_path_buf();
        assert!(list(&root)[0].live, "being recorded");
        assert!(
            std::fs::read_to_string(dir.join("transcript.md")).unwrap().starts_with("[00:00:05]")
        );
        assert!(
            std::fs::read_to_string(dir.join("hints.md")).unwrap().starts_with("## [00:01:40]")
        );
        j.finish();
        assert!(!list(&root)[0].live);
        let mut stale = Journal::start(&root, false, Duration::ZERO).unwrap();
        stale.line(1, Duration::ZERO, None, None, "x");
        let stale_dir = stale.dir().to_path_buf();
        std::mem::forget(stale);
        let next = Journal::start(&root, false, Duration::ZERO).unwrap();
        assert!(!stale_dir.join(LIVE).exists(), "a crash's marker is cleared by the next start");
        next.finish();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_moment_of_sound_with_no_words_leaves_no_folder_but_a_recording_does() {
        let root = scratch("blip");
        let mut j = Journal::start(&root, true, Duration::ZERO).unwrap();
        j.sound(Channel::Mic, &[0.1; 8000]);
        let dir = j.dir().to_path_buf();
        j.finish();
        assert!(!dir.exists(), "half a second of sound");
        let mut j = Journal::start(&root, true, Duration::ZERO).unwrap();
        j.sound(Channel::System, &[0.1; 32_000]);
        let dir = j.dir().to_path_buf();
        j.finish();
        assert!(dir.join("system.wav").exists(), "two seconds of the call are kept");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(feature = "whisper")]
    #[test]
    fn a_clean_transcript_keeps_the_live_one_and_reads_back_sorted() {
        let dir = scratch("clean");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("transcript.md"), "[00:00:01] **Them:** живой текст\n\n").unwrap();
        let lines = vec![
            (Duration::from_secs(2), Speaker::Them, " Вопрос? ".to_owned()),
            (Duration::from_secs(1), Speaker::Me, "ответ".to_owned()),
        ];
        // The window would sort; write_clean keeps the order it is given.
        let mut lines = lines;
        lines.sort_by_key(|(at, _, _)| *at);
        write_clean(&dir, &lines).unwrap();
        let clean = std::fs::read_to_string(dir.join("transcript.md")).unwrap();
        assert!(
            clean.starts_with("_Re-transcribed from the recording._\n\n[00:00:01] **Me:** ответ"),
            "{clean}"
        );
        assert!(clean.contains("[00:00:02] **Them:** Вопрос?"));
        assert_eq!(
            std::fs::read_to_string(dir.join("transcript.live.md")).unwrap(),
            "[00:00:01] **Them:** живой текст\n\n",
            "the live one is kept"
        );
        // A second run does not overwrite the kept live transcript.
        write_clean(&dir, &lines).unwrap();
        assert!(
            std::fs::read_to_string(dir.join("transcript.live.md"))
                .unwrap()
                .contains("живой текст")
        );
        assert!(!has_sound(&dir));
        std::fs::write(dir.join("mic.wav"), vec![0u8; 100]).unwrap();
        assert!(has_sound(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_names_sort_by_date() {
        let s = stamp();
        assert_eq!(s.len(), "2026-11-07_04-57-22".len());
        assert!(s.starts_with("20") && s.as_bytes()[10] == b'_', "{s}");
    }
}
