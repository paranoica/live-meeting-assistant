use std::time::Duration;

pub const RATE: u32 = 16_000;

pub fn silence_owed(since_start: Duration, since_packet: Duration, delivered: u64) -> u64 {
    if since_packet < Duration::from_millis(200) {
        return 0;
    }
    let due = (since_start.as_secs_f64() * f64::from(RATE)) as u64;
    due.saturating_sub(delivered)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Mic,
    System,
}

#[cfg(windows)]
pub use imp::Capture;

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
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };

    use super::{RATE, Source, silence_owed};

    const POLL: Duration = Duration::from_millis(10);
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

    pub struct Capture {
        quit: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    struct Open {
        client: IAudioClient,
        capture: IAudioCaptureClient,
    }

    fn open(source: Source) -> windows::core::Result<Open> {
        let devices: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let flow = match source {
            Source::Mic => eCapture,
            Source::System => eRender,
        };
        let device = unsafe { devices.GetDefaultAudioEndpoint(flow, eConsole)? };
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

    fn run(
        source: Source,
        quit: &AtomicBool,
        on_samples: &mut dyn FnMut(Vec<f32>),
        on_error: &dyn Fn(String),
    ) {
        let started = Instant::now();
        let mut delivered = 0u64;
        let mut last_packet = Instant::now();
        let mut reported = false;
        while !quit.load(Ordering::Relaxed) {
            let open = match open(source) {
                Ok(o) => o,
                Err(e) => {
                    if !reported {
                        on_error(format!("{source:?} audio: {e}"));
                        reported = true;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            };
            reported = false;
            let mut block = Vec::new();
            while !quit.load(Ordering::Relaxed) {
                std::thread::sleep(POLL);
                if let Err(e) = drain(&open, &mut block) {
                    tracing::warn!("{source:?} audio stream lost, reopening: {e}");
                    break;
                }
                let now = Instant::now();
                if !block.is_empty() {
                    last_packet = now;
                } else {
                    let owed =
                        silence_owed(now - started, now - last_packet, delivered).min(RATE as u64);
                    block.resize(owed as usize, 0.0);
                }
                if !block.is_empty() {
                    delivered += block.len() as u64;
                    on_samples(std::mem::take(&mut block));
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
}
