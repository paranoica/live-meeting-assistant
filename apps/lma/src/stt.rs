//! Speech-to-text seam. The placeholder stands in for a local Whisper model.

/// Turns one window of 16 kHz mono samples into text; empty text means "nothing said".
pub trait Transcriber: Send {
    /// # Errors
    /// Engine-specific failures; the caller logs them and keeps listening.
    fn transcribe_chunk(&mut self, audio_data: &[f32]) -> anyhow::Result<String>;
}

/// Reports speech-like energy instead of words, so the whole pipeline can run before a model is
/// wired in. Replace with a whisper.cpp (whisper-rs) or sherpa-onnx engine behind the same trait.
pub struct Placeholder {
    pub sample_rate: u32,
    pub silence_dbfs: f32,
}

impl Default for Placeholder {
    fn default() -> Self {
        Self { sample_rate: crate::audio::SAMPLE_RATE, silence_dbfs: -45.0 }
    }
}

impl Transcriber for Placeholder {
    fn transcribe_chunk(&mut self, audio_data: &[f32]) -> anyhow::Result<String> {
        let level = dbfs(audio_data);
        if level < self.silence_dbfs {
            return Ok(String::new());
        }
        let secs = audio_data.len() as f32 / self.sample_rate as f32;
        Ok(format!("[speech {secs:.1}s, {level:.0} dBFS]"))
    }
}

/// RMS level in dBFS; silence and empty input give negative infinity.
pub fn dbfs(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }
    let mean_sq = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    10.0 * mean_sq.log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_scale_square_is_zero_dbfs_and_half_is_minus_six() {
        assert!(dbfs(&[1.0, -1.0, 1.0, -1.0]).abs() < 1e-4);
        assert!((dbfs(&[0.5; 8]) - (-6.0206)).abs() < 1e-3);
    }

    #[test]
    fn silence_and_empty_are_minus_infinity_and_transcribe_to_nothing() {
        assert_eq!(dbfs(&[]), f32::NEG_INFINITY);
        assert_eq!(dbfs(&[0.0; 16]), f32::NEG_INFINITY);
        let mut p = Placeholder::default();
        assert_eq!(p.transcribe_chunk(&[]).unwrap(), "");
        assert_eq!(p.transcribe_chunk(&[0.0; 32000]).unwrap(), "");
    }

    #[test]
    fn audible_chunk_is_reported_with_duration() {
        let mut p = Placeholder::default();
        let out = p.transcribe_chunk(&[0.1; 32000]).unwrap();
        assert_eq!(out, "[speech 2.0s, -20 dBFS]");
    }

    #[test]
    fn level_just_above_and_just_below_the_threshold() {
        // 0.5 full-scale is -6.0206 dBFS.
        let mut above = Placeholder { sample_rate: 16000, silence_dbfs: -6.03 };
        assert!(!above.transcribe_chunk(&[0.5; 160]).unwrap().is_empty());
        let mut below = Placeholder { sample_rate: 16000, silence_dbfs: -6.01 };
        assert!(below.transcribe_chunk(&[0.5; 160]).unwrap().is_empty());
    }
}
