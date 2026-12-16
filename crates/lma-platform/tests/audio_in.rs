#![cfg(windows)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lma_platform::audio_in::{Capture, RATE, Source};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::core::PCWSTR;

fn tone_wav(hz: f32, secs: f32) -> Vec<u8> {
    let n = (RATE as f32 * secs) as usize;
    let mut pcm = Vec::with_capacity(n * 2);
    for i in 0..n {
        let s = (2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin() * 0.5;
        pcm.extend_from_slice(&((s * i16::MAX as f32) as i16).to_le_bytes());
    }
    let mut w = Vec::new();
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(&pcm);
    w
}

fn record(source: Source, secs: f32, during: impl FnOnce()) -> Vec<f32> {
    let got = Arc::new(Mutex::new(Vec::new()));
    let sink = got.clone();
    let errors = Arc::new(Mutex::new(Vec::new()));
    let errs = errors.clone();
    let cap = Capture::start(
        source,
        move |b| sink.lock().unwrap().extend(b),
        move |e| errs.lock().unwrap().push(e),
    )
    .unwrap();
    during();
    std::thread::sleep(Duration::from_secs_f32(secs));
    let t = Instant::now();
    drop(cap);
    assert!(t.elapsed() < Duration::from_millis(500), "stopping takes {:?}", t.elapsed());
    assert!(errors.lock().unwrap().is_empty(), "{:?}", errors.lock().unwrap());
    got.lock().unwrap().clone()
}

fn power(x: &[f32], hz: f32) -> f32 {
    let w = 2.0 * std::f32::consts::PI * hz / RATE as f32;
    let (mut re, mut im) = (0.0f32, 0.0f32);
    for (i, s) in x.iter().enumerate() {
        re += s * (w * i as f32).cos();
        im += s * (w * i as f32).sin();
    }
    (re * re + im * im) / x.len() as f32
}

fn about(n: usize, secs: f32) -> bool {
    let want = RATE as f32 * secs;
    (n as f32) > want * 0.75 && (n as f32) < want * 1.3
}

#[test]
fn loopback_hears_what_plays_at_16_khz_mono() {
    let wav = tone_wav(440.0, 1.2);
    let got = record(Source::System, 1.5, || unsafe {
        let ok = PlaySoundW(
            PCWSTR(wav.as_ptr() as *const u16),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
        assert!(ok.as_bool(), "PlaySound failed");
    });
    assert!(about(got.len(), 1.5), "{} samples for 1.5 s", got.len());
    let loud = got.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(loud > 0.05, "peak {loud}");
    let (at, off) = (power(&got, 440.0), power(&got, 1000.0));
    assert!(at > off * 20.0, "440 Hz {at} vs 1 kHz {off}");
}

#[test]
fn a_silent_system_still_moves_the_clock() {
    let got = record(Source::System, 1.0, || {});
    assert!(about(got.len(), 1.0), "{} samples for 1 s", got.len());
    assert!(got.iter().all(|s| s.abs() < 0.01), "nothing plays, so nothing is heard");
}

#[test]
fn the_microphone_streams_at_16_khz() {
    let got = record(Source::Mic, 1.0, || {});
    assert!(about(got.len(), 1.0), "{} samples for 1 s", got.len());
}
