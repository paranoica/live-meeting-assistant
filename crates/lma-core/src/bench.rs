//! `lma bench-stt`: how well and how fast speech recognition works on recordings with known
//! text, cut into utterances by voice activity the way live audio is.

/// Mono 16 kHz samples from a PCM (16-bit) or float (32-bit) WAV file of any rate and channel
/// count.
///
/// # Errors
/// When the bytes are not such a WAV file.
pub fn read_wav(bytes: &[u8]) -> anyhow::Result<Vec<f32>> {
    anyhow::ensure!(
        bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
        "not a WAV file"
    );
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let (mut fmt, mut data) = (None, None);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let len = u32_at(bytes, at + 4) as usize;
        let body = &bytes[at + 8..(at + 8 + len).min(bytes.len())];
        match &bytes[at..at + 4] {
            b"fmt " if body.len() >= 16 => fmt = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        at += 8 + len + len % 2;
    }
    let (fmt, data) = (
        fmt.ok_or_else(|| anyhow::anyhow!("no fmt chunk"))?,
        data.ok_or_else(|| anyhow::anyhow!("no data chunk"))?,
    );
    let (format, channels, rate, bits) =
        (u16_at(fmt, 0), u16_at(fmt, 2), u32_at(fmt, 4), u16_at(fmt, 14));
    anyhow::ensure!(channels > 0 && rate > 0, "no channels or no sample rate");
    let samples: Vec<f32> = match (format, bits) {
        (1, 16) => data
            .chunks_exact(2)
            .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
            .collect(),
        (3, 32) => {
            data.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
        }
        _ => anyhow::bail!(
            "only 16-bit PCM and 32-bit float WAV are read (format {format}, {bits} bits)"
        ),
    };
    let mono: Vec<f32> = samples
        .chunks_exact(usize::from(channels))
        .map(|f| f.iter().sum::<f32>() / f32::from(channels))
        .collect();
    Ok(resample(&mono, rate, crate::audio::SAMPLE_RATE))
}

/// Linear interpolation; enough for speech going into a recogniser.
fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let n = (input.len() as u64 * u64::from(to) / u64::from(from)) as usize;
    let step = f64::from(from) / f64::from(to);
    (0..n)
        .map(|i| {
            let pos = i as f64 * step;
            let k = pos.floor() as usize;
            let frac = (pos - k as f64) as f32;
            let a = input[k.min(input.len() - 1)];
            let b = input[(k + 1).min(input.len() - 1)];
            a + (b - a) * frac
        })
        .collect()
}

/// What `lma bench-stt` was asked to do.
#[cfg(feature = "whisper")]
pub struct Options {
    pub dir: std::path::PathBuf,
    pub texts: std::path::PathBuf,
    pub model: std::path::PathBuf,
    /// The small model that tells Russian from English under `auto`.
    pub detector: Option<std::path::PathBuf>,
    pub vad: std::path::PathBuf,
    pub gpu: bool,
    pub language: String,
    pub vocabulary: String,
    /// `whisper`, or `sherpa` for a transducer directory in `model`.
    pub engine: String,
    /// How the recordings are cut: `offline` (Whisper's VAD on the whole file), or the live
    /// cutters, `silero` and `loudness`.
    pub cut: String,
    pub threads: i32,
}

/// Runs every `<name>.wav` in `dir` that has `<name>.txt` in `texts` and prints, per file,
/// the error rates and how long recognition took. The recognised text goes next to the WAV as
/// `<name>.<model>.txt`, and per utterance (start, end, ms, language, text) as
/// `<name>.<model>.tsv`.
///
/// # Errors
/// When the models cannot be loaded or a file cannot be read.
#[cfg(feature = "whisper")]
pub fn run(o: &Options) -> anyhow::Result<()> {
    use std::time::{Duration, Instant};

    use anyhow::Context;
    use whisper_rs::{WhisperVadContext, WhisperVadContextParams};

    use crate::stt::Hear;
    use crate::stt::whisper::Whisper;

    let load = Instant::now();
    let mut stt: Box<dyn Hear> = match o.engine.as_str() {
        "whisper" => Box::new(Whisper::new(
            &o.model,
            o.detector.as_deref().filter(|_| o.language == "auto"),
            o.gpu.then_some(0),
            &o.language,
            o.vocabulary.clone(),
        )?),
        #[cfg(feature = "sherpa")]
        "sherpa" => Box::new(crate::stt::sherpa::Sherpa::new(&o.model, o.threads)?),
        other => anyhow::bail!("unknown engine {other}"),
    };
    let mut vad_params = WhisperVadContextParams::new();
    vad_params.set_use_gpu(false);
    let vad_path = o.vad.to_str().context("VAD model path is not UTF-8")?;
    let mut vad = WhisperVadContext::new(vad_path, vad_params).context("load the VAD model")?;
    println!(
        "model {} loaded in {:.1} s, gpu: {}, language detector: {}",
        o.model.display(),
        load.elapsed().as_secs_f32(),
        o.gpu,
        o.detector
            .as_deref()
            .filter(|_| o.language == "auto")
            .map_or("none".into(), |p| p.display().to_string()),
    );
    let tag =
        o.model.file_name().and_then(|s| s.to_str()).unwrap_or("model").trim_end_matches(".bin");
    let mut wavs: Vec<_> = std::fs::read_dir(&o.dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "wav"))
        .collect();
    wavs.sort();
    anyhow::ensure!(!wavs.is_empty(), "no .wav files in {}", o.dir.display());
    println!(
        "{:<10} {:>6} {:>6} {:>7} {:>6} {:>8} {:>8}  langs",
        "file", "WER", "CER", "audio", "RTF", "p50 ms", "max ms"
    );
    for wav in wavs {
        let name = wav.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
        let reference = match std::fs::read_to_string(o.texts.join(format!("{name}.txt"))) {
            Ok(t) => t,
            Err(_) => {
                println!("{name:<10} skipped: no {name}.txt in {}", o.texts.display());
                continue;
            }
        };
        let audio = read_wav(&std::fs::read(&wav)?).with_context(|| wav.display().to_string())?;
        let rate = crate::audio::SAMPLE_RATE as f32;
        let segments: Vec<(usize, usize)> = match o.cut.as_str() {
            "offline" => vad
                .segments_from_samples(utterances(), &audio)
                .context("voice activity detection")?
                // Timestamps are in hundredths of a second.
                .map(|seg| {
                    let a = ((seg.start / 100.0 * rate) as usize).min(audio.len());
                    (a, ((seg.end / 100.0 * rate) as usize).clamp(a, audio.len()))
                })
                .collect(),
            // As live capture hands them over: 20 ms blocks, then a flush at the end.
            live => {
                let model = models_dir().join("silero_vad.onnx");
                let mut cut =
                    crate::audio::Cutter::new(-45.0, (live == "silero").then_some(&*model));
                anyhow::ensure!(cut.is_silero() == (live == "silero"), "Silero did not load");
                let mut out: Vec<_> = audio.chunks(320).flat_map(|c| cut.push(c)).collect();
                out.extend(cut.flush());
                out.into_iter()
                    .map(|u| {
                        let a = usize::try_from(u.start).unwrap_or(0).min(audio.len());
                        (a, (a + u.audio.len()).min(audio.len()))
                    })
                    .collect()
            }
        };
        let mut heard = Vec::new();
        let mut langs = Vec::new();
        let mut took = Vec::new();
        let mut rows = String::new();
        for (a, b) in segments {
            if std::env::var_os("LMA_BENCH_TRACE").is_some() {
                eprintln!(
                    "segment {:.2}-{:.2} s ({} samples)",
                    a as f32 / rate,
                    b as f32 / rate,
                    b - a
                );
            }
            let t = Instant::now();
            let h = stt.hear(&audio[a..b])?;
            let spent = t.elapsed();
            took.push(spent);
            rows.push_str(&format!(
                "{:.2}\t{:.2}\t{}\t{}\t{}\n",
                a as f32 / rate,
                b as f32 / rate,
                spent.as_millis(),
                h.lang.unwrap_or("?"),
                h.text.replace(['\t', '\n'], " "),
            ));
            langs.push(h.lang.unwrap_or("?"));
            heard.push(h.text);
        }
        let text = heard.join(" ");
        std::fs::write(o.dir.join(format!("{name}.{tag}.txt")), &text)?;
        std::fs::write(o.dir.join(format!("{name}.{tag}.tsv")), rows)?;
        let total: Duration = took.iter().sum();
        let secs = audio.len() as f32 / rate;
        took.sort();
        let ms = |d: Option<&Duration>| d.map_or(0, |d| d.as_millis());
        langs.dedup();
        println!(
            "{name:<10} {:>5.1}% {:>5.1}% {:>6.1}s {:>6.2} {:>8} {:>8}  {}",
            crate::wer::wer(&reference, &text) * 100.0,
            crate::wer::cer(&reference, &text) * 100.0,
            secs,
            total.as_secs_f32() / secs.max(0.001),
            ms(took.get(took.len() / 2)),
            ms(took.last()),
            langs.join(","),
        );
    }
    Ok(())
}

#[cfg(feature = "whisper")]
fn models_dir() -> std::path::PathBuf {
    crate::config::Config::data_dir().join("models")
}

/// Utterances the way a live call is cut: a pause of half a second ends one, and none runs
/// longer than 15 seconds.
#[cfg(feature = "whisper")]
fn utterances() -> whisper_rs::WhisperVadParams {
    let mut p = whisper_rs::WhisperVadParams::new();
    p.set_threshold(0.5);
    p.set_min_speech_duration(250);
    p.set_min_silence_duration(500);
    p.set_max_speech_duration(15.0);
    p.set_speech_pad(100);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(format: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        out.extend_from_slice(b"LIST\x04\0\0\0junk");
        out.extend_from_slice(b"fmt \x10\0\0\0");
        out.extend_from_slice(&format.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        let block = channels * bits / 8;
        out.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
        out.extend_from_slice(&block.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn pcm16_mono_at_16k_comes_through() {
        let data: Vec<u8> = [0i16, 16384, -32768].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(read_wav(&wav(1, 1, 16_000, 16, &data)).unwrap(), vec![0.0, 0.5, -1.0]);
    }

    #[test]
    fn stereo_is_averaged_and_32k_halved() {
        // Two stereo frames per output sample; left and right differ.
        let frames = [(16384i16, 0i16), (16384, 0), (-16384, -16384), (-16384, -16384)];
        let data: Vec<u8> =
            frames.iter().flat_map(|(l, r)| [l.to_le_bytes(), r.to_le_bytes()].concat()).collect();
        assert_eq!(read_wav(&wav(1, 2, 32_000, 16, &data)).unwrap(), vec![0.25, -0.5]);
    }

    #[test]
    fn float32_is_read() {
        let data: Vec<u8> = [0.25f32, -0.75].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(read_wav(&wav(3, 1, 16_000, 32, &data)).unwrap(), vec![0.25, -0.75]);
    }

    #[test]
    fn other_files_are_refused() {
        assert!(read_wav(b"not a wav at all").is_err());
        assert!(read_wav(&wav(1, 1, 16_000, 8, &[1, 2])).is_err(), "8-bit is not handled");
        assert!(read_wav(&wav(1, 0, 16_000, 16, &[])).is_err(), "no channels");
    }
}
