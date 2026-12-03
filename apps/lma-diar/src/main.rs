// Diarization over-split probe using parakeet-rs Nemotron-3 Sortformer (end-to-end), the
// alternative to the titanet voices::Prints clustering. Prints speaker segments and the
// distinct-speaker count for a clip, so it can be compared against the known speaker count.
//   parakeet-diar <nemotron3_diar_v3.onnx> <clip.wav>
use std::collections::BTreeSet;

use anyhow::Context;
use parakeet_rs::sortformer::{DiarizationConfig, Sortformer};
use parakeet_rs::ExecutionConfig;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let model = args.next().context("usage: parakeet-diar <model.onnx> <clip.wav>")?;
    let wav = args.next().context("usage: parakeet-diar <model.onnx> <clip.wav>")?;

    let mut reader = hound::WavReader::open(&wav).with_context(|| format!("open {wav}"))?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<Result<_, _>>()?
        }
    };

    let env = parakeet_rs::ort::init().build().context("init onnxruntime")?;
    let exec = ExecutionConfig::new().with_environment(env);
    let mut diar = Sortformer::with_config(&model, Some(exec), DiarizationConfig::default())
        .map_err(|e| anyhow::anyhow!("load {model}: {e}"))?;
    let segs = diar
        .diarize(samples, spec.sample_rate, spec.channels)
        .map_err(|e| anyhow::anyhow!("diarize {wav}: {e}"))?;

    for s in &segs {
        println!(
            "spk{} {:.2}-{:.2}",
            s.speaker_id,
            s.start as f64 / 16_000.0,
            s.end as f64 / 16_000.0
        );
    }
    let speakers: BTreeSet<usize> = segs.iter().map(|s| s.speaker_id).collect();
    eprintln!("{}: {} segments, {} distinct speakers", wav, segs.len(), speakers.len());
    Ok(())
}
