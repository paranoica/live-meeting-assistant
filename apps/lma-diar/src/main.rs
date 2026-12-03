// Offline speaker diarization with parakeet-rs Nemotron-3 Sortformer (end-to-end).
//
// Two modes:
//   parakeet-diar <model.onnx> <clip.wav>   one-shot: print segments and the speaker count
//   parakeet-diar --serve <model.onnx>      daemon: diarize audio windows from stdin
//
// Serve protocol, so the live pipeline can reuse one loaded model: a request is a little-endian
// u32 sample count followed by that many little-endian f32 samples (16 kHz mono); the reply is
// one JSON line `[{"s":<start>,"e":<end>,"spk":<id>}, ...]` with sample offsets into the window.
use std::collections::BTreeSet;
use std::io::{self, BufReader, Read, Write};

use anyhow::Context;
use parakeet_rs::ExecutionConfig;
use parakeet_rs::sortformer::{DiarizationConfig, Sortformer};

const RATE: u32 = 16_000;

fn load(model: &str) -> anyhow::Result<Sortformer> {
    let env = parakeet_rs::ort::init().build().context("init onnxruntime")?;
    let exec = ExecutionConfig::new().with_environment(env);
    Sortformer::with_config(model, Some(exec), DiarizationConfig::default())
        .map_err(|e| anyhow::anyhow!("load {model}: {e}"))
}

fn read_wav(path: &str) -> anyhow::Result<(Vec<f32>, u32, u16)> {
    let mut reader = hound::WavReader::open(path).with_context(|| format!("open {path}"))?;
    let spec = reader.spec();
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()?
        }
    };
    Ok((samples, spec.sample_rate, spec.channels))
}

// Reads one length-prefixed window. Ok(None) on a clean end of stream (no bytes left).
fn read_frame<R: Read>(r: &mut R) -> io::Result<Option<Vec<f32>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_le_bytes(len) as usize;
    let mut bytes = vec![0u8; n * 4];
    r.read_exact(&mut bytes)?;
    Ok(Some(bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()))
}

fn segments_json(segs: &[(u64, u64, usize)]) -> String {
    let mut out = String::from("[");
    for (i, (s, e, spk)) in segs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("{{\"s\":{s},\"e\":{e},\"spk\":{spk}}}"));
    }
    out.push(']');
    out
}

fn serve(model: &str) -> anyhow::Result<()> {
    let mut diar = load(model)?;
    let mut input = BufReader::new(io::stdin().lock());
    let stdout = io::stdout();
    while let Some(window) = read_frame(&mut input)? {
        let segs =
            diar.diarize(window, RATE, 1).map_err(|e| anyhow::anyhow!("diarize window: {e}"))?;
        let rows: Vec<(u64, u64, usize)> =
            segs.iter().map(|s| (s.start, s.end, s.speaker_id)).collect();
        let mut out = stdout.lock();
        out.write_all(segments_json(&rows).as_bytes())?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
    Ok(())
}

fn one_shot(model: &str, wav: &str) -> anyhow::Result<()> {
    let (samples, rate, channels) = read_wav(wav)?;
    let mut diar = load(model)?;
    let segs = diar
        .diarize(samples, rate, channels)
        .map_err(|e| anyhow::anyhow!("diarize {wav}: {e}"))?;
    for s in &segs {
        println!(
            "spk{} {:.2}-{:.2}",
            s.speaker_id,
            s.start as f64 / f64::from(rate),
            s.end as f64 / f64::from(rate)
        );
    }
    let speakers: BTreeSet<usize> = segs.iter().map(|s| s.speaker_id).collect();
    eprintln!("{}: {} segments, {} distinct speakers", wav, segs.len(), speakers.len());
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, model] if flag == "--serve" => serve(model),
        [model, wav] => one_shot(model, wav),
        _ => {
            let _ = io::stderr().write_all(
                b"usage: parakeet-diar <model.onnx> <clip.wav>\n       parakeet-diar --serve <model.onnx>\n",
            );
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_bytes(samples: &[f32]) -> Vec<u8> {
        let mut b = (samples.len() as u32).to_le_bytes().to_vec();
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        b
    }

    #[test]
    fn a_frame_round_trips_and_the_stream_ends_cleanly() {
        let payload = [0.0f32, -1.0, 0.5, 0.25];
        let mut bytes = frame_bytes(&payload);
        bytes.extend(frame_bytes(&[]));
        let mut cur = io::Cursor::new(bytes);
        assert_eq!(read_frame(&mut cur).unwrap(), Some(payload.to_vec()));
        assert_eq!(read_frame(&mut cur).unwrap(), Some(vec![]), "a zero-length window is a window");
        assert_eq!(read_frame(&mut cur).unwrap(), None, "clean end of stream");
    }

    #[test]
    fn a_frame_cut_short_is_an_error_not_a_silent_end() {
        let mut bytes = (3u32).to_le_bytes().to_vec();
        bytes.extend_from_slice(&1.0f32.to_le_bytes()); // one sample, two promised
        let mut cur = io::Cursor::new(bytes);
        assert!(read_frame(&mut cur).is_err(), "a truncated frame must not read as end of stream");
    }

    #[test]
    fn segments_serialise_as_a_json_array() {
        assert_eq!(segments_json(&[]), "[]");
        assert_eq!(
            segments_json(&[(0, 16_000, 0), (16_000, 48_000, 1)]),
            r#"[{"s":0,"e":16000,"spk":0},{"s":16000,"e":48000,"spk":1}]"#
        );
    }
}
