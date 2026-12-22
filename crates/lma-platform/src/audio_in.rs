use std::time::Duration;

pub const RATE: u32 = 16_000;

pub fn silence_owed(since_start: Duration, since_packet: Duration, delivered: u64) -> u64 {
    if since_packet < Duration::from_millis(200) {
        return 0;
    }
    let due = (since_start.as_secs_f64() * f64::from(RATE)) as u64;
    due.saturating_sub(delivered)
}

pub const MAX_PAD: u64 = 60 * RATE as u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    Pad(u64),
    Rebase,
}

pub fn pace(since_start: Duration, since_packet: Duration, delivered: u64) -> Pace {
    match silence_owed(since_start, since_packet, delivered) {
        n if n > MAX_PAD => Pace::Rebase,
        n => Pace::Pad(n),
    }
}

pub fn describe(code: i32, source: Source) -> String {
    match (code as u32, source) {
        (0x8889_000A, Source::Mic) => "the microphone is in exclusive use by another app".into(),
        (0x8889_000A, Source::System) => "the speakers are in exclusive use by another app".into(),
        (0x8007_0005, Source::Mic) => {
            "Windows blocks microphone access for desktop apps: Settings > Privacy & security > Microphone"
                .into()
        }
        (0x8007_0490 | 0x8889_0004, Source::Mic) => "no microphone found".into(),
        (0x8007_0490 | 0x8889_0004, Source::System) => "no speakers or headphones found".into(),
        (other, _) => format!("{source:?} audio error 0x{other:08X}"),
    }
}

pub const MIC_BLOCKED: &str =
    "macOS blocks microphone access: System Settings > Privacy & Security > Microphone";

pub fn describe_mac(status: i32, source: Source) -> String {
    let code = status.to_be_bytes();
    match (status, source) {
        (0, Source::Mic) => "no microphone found".into(),
        (0, Source::System) => "no speakers or headphones found".into(),
        _ if code.iter().all(|b| b.is_ascii_graphic()) => {
            format!("{source:?} audio error '{}'", String::from_utf8_lossy(&code))
        }
        _ => format!("{source:?} audio error {status}"),
    }
}

#[cfg(any(target_os = "macos", test))]
const MUTE_SECS: u32 = 15;

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hearing {
    Blocked,
    Restored,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub struct MuteWatch {
    heard: bool,
    blocked: bool,
    zeros: usize,
    secs: u32,
}

#[cfg(any(target_os = "macos", test))]
impl MuteWatch {
    pub fn push(&mut self, samples: &[f32], playing: impl FnOnce() -> bool) -> Option<Hearing> {
        if self.heard {
            return None;
        }
        if samples.iter().any(|s| *s != 0.0) {
            self.heard = true;
            return self.blocked.then_some(Hearing::Restored);
        }
        if self.blocked {
            return None;
        }
        self.zeros += samples.len();
        if self.zeros < RATE as usize {
            return None;
        }
        self.zeros = 0;
        self.secs += u32::from(playing());
        self.blocked = self.secs >= MUTE_SECS;
        self.blocked.then_some(Hearing::Blocked)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Mic,
    System,
}

#[cfg(windows)]
pub use imp::Capture;

#[cfg(target_os = "macos")]
#[path = "audio_mac.rs"]
mod mac;

#[cfg(target_os = "macos")]
pub use mac::{Capture, output_playing};

#[cfg(windows)]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient,
        IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eCapture, eConsole,
        eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };

    use super::{Pace, RATE, Source, describe, pace};

    const POLL: Duration = Duration::from_millis(10);
    const GRACE: Duration = Duration::from_secs(5);
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

    pub struct Capture {
        quit: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    struct Open {
        client: IAudioClient,
        capture: IAudioCaptureClient,
    }

    fn flow(source: Source) -> windows::Win32::Media::Audio::EDataFlow {
        match source {
            Source::Mic => eCapture,
            Source::System => eRender,
        }
    }

    fn open(source: Source) -> windows::core::Result<Open> {
        let devices: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let device = unsafe { devices.GetDefaultAudioEndpoint(flow(source), eConsole)? };
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None)? };
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: 1,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let mut flags =
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if source == Source::System {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        }
        let capture: IAudioCaptureClient = unsafe { client.GetService()? };
        unsafe { client.Start()? };
        Ok(Open { client, capture })
    }

    fn drain(open: &Open, out: &mut Vec<f32>) -> windows::core::Result<()> {
        loop {
            let frames = unsafe { open.capture.GetNextPacketSize()? };
            if frames == 0 {
                return Ok(());
            }
            let mut data = std::ptr::null_mut();
            let mut got = 0u32;
            let mut flags = 0u32;
            unsafe { open.capture.GetBuffer(&mut data, &mut got, &mut flags, None, None)? };
            let n = got as usize;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                out.extend(std::iter::repeat_n(0.0, n));
            } else {
                out.extend_from_slice(unsafe { std::slice::from_raw_parts(data as *const f32, n) });
            }
            unsafe { open.capture.ReleaseBuffer(got)? };
        }
    }

    fn default_id(source: Source) -> Option<String> {
        let devices: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;
        let device = unsafe { devices.GetDefaultAudioEndpoint(flow(source), eConsole) }.ok()?;
        let id = unsafe { device.GetId() }.ok()?;
        let text = unsafe { id.to_string() }.ok();
        unsafe { CoTaskMemFree(Some(id.0 as *const core::ffi::c_void)) };
        text
    }

    fn nap(quit: &AtomicBool, total: Duration) {
        let until = Instant::now() + total;
        while !quit.load(Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(POLL);
        }
    }

    fn run(
        source: Source,
        quit: &AtomicBool,
        on_samples: &mut dyn FnMut(Vec<f32>),
        on_error: &dyn Fn(String),
    ) {
        let mut started = Instant::now();
        let mut delivered = 0u64;
        let mut last_packet = Instant::now();
        let mut ever_open = false;
        let mut failing_since: Option<Instant> = None;
        let mut reported = false;
        while !quit.load(Ordering::Relaxed) {
            let opened = default_id(source);
            let open = match open(source) {
                Ok(o) => o,
                Err(e) => {
                    let since = *failing_since.get_or_insert_with(Instant::now);
                    if !reported && (!ever_open || since.elapsed() >= GRACE) {
                        on_error(describe(e.code().0, source));
                        reported = true;
                    }
                    nap(quit, Duration::from_millis(500));
                    continue;
                }
            };
            ever_open = true;
            failing_since = None;
            reported = false;
            let mut block = Vec::new();
            let mut polls = 0u32;
            while !quit.load(Ordering::Relaxed) {
                std::thread::sleep(POLL);
                if let Err(e) = drain(&open, &mut block) {
                    tracing::warn!("{source:?} audio stream lost, reopening: {e}");
                    failing_since = Some(Instant::now());
                    nap(quit, Duration::from_millis(100));
                    break;
                }
                polls += 1;
                let moved = polls.is_multiple_of(100) && default_id(source) != opened;
                let now = Instant::now();
                if !block.is_empty() {
                    last_packet = now;
                } else {
                    match pace(now - started, now - last_packet, delivered) {
                        Pace::Pad(n) => block.resize(n as usize, 0.0),
                        Pace::Rebase => {
                            started =
                                now - Duration::from_secs_f64(delivered as f64 / f64::from(RATE));
                        }
                    }
                }
                if !block.is_empty() {
                    delivered += block.len() as u64;
                    on_samples(std::mem::take(&mut block));
                }
                if moved {
                    tracing::info!("{source:?} audio: the default device changed, reopening");
                    break;
                }
            }
            let _ = unsafe { open.client.Stop() };
        }
    }

    impl Capture {
        pub fn start(
            source: Source,
            mut on_samples: impl FnMut(Vec<f32>) + Send + 'static,
            on_error: impl Fn(String) + Send + 'static,
        ) -> std::io::Result<Self> {
            let quit = Arc::new(AtomicBool::new(false));
            let flag = quit.clone();
            let thread =
                std::thread::Builder::new().name(format!("audio-{source:?}")).spawn(move || {
                    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                    if com.is_err() {
                        on_error(format!("{source:?} audio: COM: {com:?}"));
                        return;
                    }
                    run(source, &flag, &mut on_samples, &on_error);
                    unsafe { CoUninitialize() };
                })?;
            Ok(Self { quit, thread: Some(thread) })
        }
    }

    impl Capture {
        pub fn request_stop(&self) {
            self.quit.store(true, Ordering::Relaxed);
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            self.quit.store(true, Ordering::Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn seconds(w: &mut MuteWatch, n: usize, value: f32, playing: bool) -> Vec<Hearing> {
        (0..n * 100).filter_map(|_| w.push(&[value; 160], || playing)).collect()
    }

    #[test]
    fn zeros_while_something_plays_mean_the_sound_is_blocked() {
        let mut w = MuteWatch::default();
        assert_eq!(seconds(&mut w, 14, 0.0, true), []);
        assert_eq!(seconds(&mut w, 1, 0.0, true), [Hearing::Blocked]);
        assert_eq!(seconds(&mut w, 60, 0.0, true), [], "said once");
        assert_eq!(seconds(&mut w, 1, 0.1, true), [Hearing::Restored]);
        assert_eq!(seconds(&mut w, 60, 0.0, true), [], "a pause after sound is only a pause");
    }

    #[test]
    fn silence_with_nothing_playing_or_after_sound_is_not_a_block() {
        assert_eq!(seconds(&mut MuteWatch::default(), 600, 0.0, false), []);
        let mut w = MuteWatch::default();
        assert_eq!(seconds(&mut w, 1, 0.001, true), []);
        assert_eq!(seconds(&mut w, 600, 0.0, true), []);
    }

    #[test]
    fn a_quiet_loopback_is_padded_up_to_the_clock() {
        assert_eq!(silence_owed(MS(1000), MS(1000), 0), 16_000);
        assert_eq!(silence_owed(MS(2500), MS(300), 32_000), 8_000);
        assert_eq!(silence_owed(MS(1000), MS(200), 15_000), 1_000, "200 ms without data is quiet");
    }

    #[test]
    fn a_live_stream_is_never_padded() {
        assert_eq!(silence_owed(MS(1000), MS(199), 0), 0, "data came recently");
        assert_eq!(
            silence_owed(MS(100_000), MS(10), 1_590_000),
            0,
            "slow clock drift is left alone"
        );
        assert_eq!(silence_owed(MS(1000), MS(1000), 20_000), 0, "ahead of the clock");
        assert_eq!(silence_owed(MS(1000), MS(1000), 16_000), 0);
        assert_eq!(silence_owed(Duration::ZERO, Duration::ZERO, 0), 0);
    }

    #[test]
    fn a_short_gap_is_padded_and_a_long_one_moves_the_timeline() {
        assert_eq!(pace(MS(1000), MS(1000), 0), Pace::Pad(16_000));
        assert_eq!(pace(MS(8000), MS(8000), 0), Pace::Pad(128_000), "a lost device is padded");
        assert_eq!(pace(MS(60_000), MS(60_000), 0), Pace::Pad(MAX_PAD), "a minute is still padded");
        assert_eq!(pace(MS(60_001), MS(60_001), 0), Pace::Rebase, "past a minute the clock moves");
        assert_eq!(pace(MS(600_000), MS(600_000), 0), Pace::Rebase, "a laptop sleep");
        assert_eq!(pace(MS(596_000), MS(1_000), 9_520_000), Pace::Pad(16_000), "after a rebase");
        assert_eq!(pace(MS(1000), MS(10), 0), Pace::Pad(0), "data is flowing");
    }

    #[test]
    fn mac_errors_name_the_device_or_the_four_letter_code() {
        assert!(describe_mac(0, Source::Mic).contains("no microphone"));
        assert!(describe_mac(0, Source::System).contains("no speakers"));
        let named = describe_mac(i32::from_be_bytes(*b"nope"), Source::System);
        assert!(named.contains("'nope'") && named.contains("System"), "{named}");
        assert!(describe_mac(-66680, Source::Mic).contains("-66680"));
    }

    #[test]
    fn common_audio_errors_say_what_to_do() {
        let code = |c: u32| c as i32;
        assert!(describe(code(0x8889_000A), Source::Mic).contains("another app"));
        assert!(describe(code(0x8007_0005), Source::Mic).contains("Privacy"));
        assert!(describe(code(0x8007_0490), Source::Mic).contains("no microphone"));
        assert!(describe(code(0x8889_0004), Source::System).contains("no speakers"));
        assert!(describe(code(0x8007_0490), Source::System).contains("no speakers"));
        let other = describe(code(0x8000_4005), Source::System);
        assert!(other.contains("0x80004005"), "{other}");
        assert!(other.contains("System"), "{other}");
    }
}
