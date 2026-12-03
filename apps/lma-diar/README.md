# lma-diar

Offline speaker diarization with parakeet-rs Sortformer (end-to-end, overlap-aware). Reads a
WAV, prints speaker segments and the distinct-speaker count. A batch tool: it takes the whole
clip at once, unlike the live per-utterance voice clustering in `lma-core::voices`.

Kept out of the Cargo workspace on purpose. It links its own onnxruntime through the `ort`
crate, while `lma-core` links sherpa-onnx's `libonnxruntime.so`; two onnxruntime builds in one
process clash, so this stays a separate binary with its own dependency tree and target dir.

## Model

`nemotron3_diar_v3.onnx` (~384 MiB) from the sherpa-onnx `asr-models` release. It must expose the
`preds_diar` / `preds_hires` outputs (the Nemotron-3 export, not the Sortformer v2 files). Not
committed. Place it anywhere and pass its path as the first argument.

## Build and run

```
cargo build --release
./target/release/parakeet-diar <model.onnx> <clip.wav>
```

Output: one `spk<id> <start>-<end>` line per segment, then a summary count on stderr.
