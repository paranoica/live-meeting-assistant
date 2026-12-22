use std::ffi::{CStr, c_void};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{AnyThread, msg_send};
use objc2_audio_toolbox::{
    AudioQueueAllocateBuffer, AudioQueueBufferRef, AudioQueueDispose, AudioQueueEnqueueBuffer,
    AudioQueueGetProperty, AudioQueueNewInput, AudioQueueRef, AudioQueueStart,
    kAudioQueueProperty_IsRunning,
};
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap,
    AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress, CATapDescription,
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceNameKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioDevicePropertyDeviceIsRunning,
    kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioSubTapDriftCompensationKey,
    kAudioSubTapUIDKey, kAudioTapPropertyFormat,
};
use objc2_core_audio_types::{
    AudioBufferList, AudioStreamBasicDescription, AudioStreamPacketDescription, AudioTimeStamp,
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM,
};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};

use crate::resample::Resampler;

use super::{MIC_BLOCKED, Pace, RATE, Source, describe_mac, pace};

const POLL: Duration = Duration::from_millis(10);
const GRACE: Duration = Duration::from_secs(5);
const STOP_WAIT: Duration = Duration::from_secs(1);
const MIC_STALL: Duration = Duration::from_secs(3);
const BUFFERS: usize = 4;
const BUFFER_BYTES: u32 = RATE / 50 * 4;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static NSString;
}

pub struct Capture {
    quit: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Tap(AudioObjectID);

impl Tap {
    fn rate(&self) -> Result<f64, i32> {
        Ok(property(self.0, kAudioTapPropertyFormat, pcm(0.0))?.mSampleRate)
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        unsafe { AudioHardwareDestroyProcessTap(self.0) };
    }
}

struct Aggregate {
    id: AudioObjectID,
    rate: f64,
    tap: Tap,
}

impl Drop for Aggregate {
    fn drop(&mut self) {
        unsafe { AudioHardwareDestroyAggregateDevice(self.id) };
    }
}

struct Queue(AudioQueueRef);

impl Drop for Queue {
    fn drop(&mut self) {
        unsafe { AudioQueueDispose(self.0, true) };
    }
}

struct Reader {
    proc: AudioDeviceIOProcID,
    device: Aggregate,
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe {
            AudioDeviceStop(self.device.id, self.proc);
            AudioDeviceDestroyIOProcID(self.device.id, self.proc);
        }
    }
}

enum Stream {
    Microphone(Queue),
    System(Reader),
}

impl Stream {
    fn running(&self) -> bool {
        match self {
            Self::Microphone(queue) => queue.running(),
            Self::System(reader) => {
                property(reader.device.id, kAudioDevicePropertyDeviceIsRunning, 0u32)
                    .is_ok_and(|on| on != 0)
            }
        }
    }

    fn rate_changed(&self) -> bool {
        match self {
            Self::Microphone(_) => false,
            Self::System(reader) => {
                reader.device.tap.rate().is_ok_and(|now| now > 0.0 && now != reader.device.rate)
            }
        }
    }
}

type Heard = Mutex<Vec<f32>>;

struct Open {
    stream: Stream,
    heard: Box<Heard>,
    resampler: Option<Resampler>,
}

impl Open {
    fn take(&mut self) -> Vec<f32> {
        let raw = std::mem::take(&mut *self.heard.lock().expect("audio lock"));
        match &mut self.resampler {
            Some(r) => r.push(&raw),
            None => raw,
        }
    }
}

impl Queue {
    fn running(&self) -> bool {
        let mut on = 0u32;
        let mut size = size_of::<u32>() as u32;
        let status = unsafe {
            AudioQueueGetProperty(
                self.0,
                kAudioQueueProperty_IsRunning,
                NonNull::from(&mut on).cast(),
                NonNull::from(&mut size),
            )
        };
        status == 0 && on != 0
    }
}

fn check(status: i32) -> Result<(), i32> {
    if status == 0 { Ok(()) } else { Err(status) }
}

fn property<T: Copy>(object: AudioObjectID, selector: u32, empty: T) -> Result<T, i32> {
    let mut address = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut value = empty;
    let mut size = size_of::<T>() as u32;
    check(unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    })?;
    Ok(value)
}

pub fn output_playing() -> bool {
    default_device(Source::System).is_some_and(|id| {
        property(id, kAudioDevicePropertyDeviceIsRunningSomewhere, 0u32).is_ok_and(|on| on != 0)
    })
}

fn default_device(source: Source) -> Option<AudioObjectID> {
    let selector = match source {
        Source::Mic => kAudioHardwarePropertyDefaultInputDevice,
        Source::System => kAudioHardwarePropertyDefaultOutputDevice,
    };
    property(kAudioObjectSystemObject as AudioObjectID, selector, 0).ok().filter(|id| *id != 0)
}

fn dictionary(entries: &[(&CStr, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<Retained<NSString>> =
        entries.iter().map(|(k, _)| NSString::from_str(&k.to_string_lossy())).collect();
    let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let values: Vec<&AnyObject> = entries.iter().map(|(_, v)| *v).collect();
    NSDictionary::from_slices(&keys, &values)
}

fn tap_everything() -> Result<Aggregate, i32> {
    let nobody: Retained<NSArray<NSNumber>> = NSArray::new();
    let description = unsafe {
        CATapDescription::initMonoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &nobody)
    };
    unsafe { description.setPrivate(true) };
    let mut tap: AudioObjectID = 0;
    check(unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut tap) })?;
    let tap = Tap(tap);
    let rate = tap.rate()?;
    if rate <= 0.0 {
        return Err(0);
    }

    let yes = NSNumber::new_bool(true);
    let tap_uid = unsafe { description.UUID() }.UUIDString();
    let sub_tap =
        dictionary(&[(kAudioSubTapUIDKey, &tap_uid), (kAudioSubTapDriftCompensationKey, &yes)]);
    let taps = NSArray::from_slice(&[&*sub_tap]);
    let uid = NSUUID::new().UUIDString();
    let name = NSString::from_str("System audio");
    let whole = dictionary(&[
        (kAudioAggregateDeviceNameKey, &name),
        (kAudioAggregateDeviceUIDKey, &uid),
        (kAudioAggregateDeviceIsPrivateKey, &yes),
        (kAudioAggregateDeviceTapAutoStartKey, &yes),
        (kAudioAggregateDeviceTapListKey, &taps),
    ]);
    let whole = unsafe { &*Retained::as_ptr(&whole).cast::<CFDictionary>() };
    let mut id: AudioObjectID = 0;
    check(unsafe { AudioHardwareCreateAggregateDevice(whole, NonNull::from(&mut id)) })?;
    Ok(Aggregate { id, rate, tap })
}

unsafe extern "C-unwind" fn on_buffer(
    heard: *mut c_void,
    queue: AudioQueueRef,
    buffer: AudioQueueBufferRef,
    _start: NonNull<AudioTimeStamp>,
    _packets: u32,
    _descriptions: *const AudioStreamPacketDescription,
) {
    let heard = unsafe { &*heard.cast::<Heard>() };
    let b = unsafe { &*buffer };
    let samples = unsafe {
        std::slice::from_raw_parts(
            b.mAudioData.as_ptr().cast::<f32>(),
            b.mAudioDataByteSize as usize / size_of::<f32>(),
        )
    };
    if let Ok(mut h) = heard.lock() {
        h.extend_from_slice(samples);
    }
    unsafe { AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null()) };
}

unsafe extern "C-unwind" fn on_input(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    heard: *mut c_void,
) -> i32 {
    let heard = unsafe { &*heard.cast::<Heard>() };
    let list = unsafe { input.as_ref() };
    let b = &list.mBuffers[0];
    if list.mNumberBuffers == 0 || b.mData.is_null() || b.mNumberChannels == 0 {
        return 0;
    }
    let samples = unsafe {
        std::slice::from_raw_parts(
            b.mData.cast::<f32>(),
            b.mDataByteSize as usize / size_of::<f32>(),
        )
    };
    if let Ok(mut h) = heard.lock() {
        h.extend(samples.iter().step_by(b.mNumberChannels as usize));
    }
    0
}

fn pcm(rate: f64) -> AudioStreamBasicDescription {
    AudioStreamBasicDescription {
        mSampleRate: rate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
        mBytesPerPacket: 4,
        mFramesPerPacket: 1,
        mBytesPerFrame: 4,
        mChannelsPerFrame: 1,
        mBitsPerChannel: 32,
        mReserved: 0,
    }
}

fn open_system() -> Result<Open, i32> {
    let device = tap_everything()?;
    let heard = Box::new(Heard::default());
    let mut proc: AudioDeviceIOProcID = None;
    check(unsafe {
        AudioDeviceCreateIOProcID(
            device.id,
            Some(on_input),
            (&raw const *heard).cast_mut().cast(),
            NonNull::from(&mut proc),
        )
    })?;
    let resampler = Some(Resampler::new(device.rate, f64::from(RATE)));
    let reader = Reader { proc, device };
    check(unsafe { AudioDeviceStart(reader.device.id, reader.proc) })?;
    Ok(Open { stream: Stream::System(reader), heard, resampler })
}

fn open_microphone() -> Result<Open, i32> {
    let mut format = pcm(f64::from(RATE));
    let heard = Box::new(Heard::default());
    let mut queue: AudioQueueRef = std::ptr::null_mut();
    check(unsafe {
        AudioQueueNewInput(
            NonNull::from(&mut format),
            Some(on_buffer),
            (&raw const *heard).cast_mut().cast(),
            None,
            None,
            0,
            NonNull::from(&mut queue),
        )
    })?;
    let queue = Queue(queue);
    for _ in 0..BUFFERS {
        let mut buffer: AudioQueueBufferRef = std::ptr::null_mut();
        check(unsafe {
            AudioQueueAllocateBuffer(queue.0, BUFFER_BYTES, NonNull::from(&mut buffer))
        })?;
        check(unsafe { AudioQueueEnqueueBuffer(queue.0, buffer, 0, std::ptr::null()) })?;
    }
    check(unsafe { AudioQueueStart(queue.0, std::ptr::null()) })?;
    Ok(Open { stream: Stream::Microphone(queue), heard, resampler: None })
}

fn open(source: Source) -> Result<Open, i32> {
    match source {
        Source::Mic => open_microphone(),
        Source::System => open_system(),
    }
}

fn nap(quit: &AtomicBool, total: Duration) {
    let until = Instant::now() + total;
    while !quit.load(Ordering::Relaxed) && Instant::now() < until {
        std::thread::sleep(POLL);
    }
}

fn microphone_allowed(quit: &AtomicBool) -> bool {
    const UNDECIDED: isize = 0;
    const ALLOWED: isize = 3;
    let Some(device) = AnyClass::get(c"AVCaptureDevice") else { return true };
    let status = || -> isize {
        unsafe { msg_send![device, authorizationStatusForMediaType: AVMediaTypeAudio] }
    };
    if status() == UNDECIDED {
        let answered = RcBlock::new(|_: Bool| {});
        let _: () = unsafe {
            msg_send![device, requestAccessForMediaType: AVMediaTypeAudio, completionHandler: &*answered]
        };
        while status() == UNDECIDED && !quit.load(Ordering::Relaxed) {
            nap(quit, Duration::from_millis(200));
        }
    }
    status() == ALLOWED
}

fn run(
    source: Source,
    quit: &AtomicBool,
    on_samples: &mut dyn FnMut(Vec<f32>),
    on_error: &dyn Fn(String),
) {
    if source == Source::Mic && !microphone_allowed(quit) {
        if quit.load(Ordering::Relaxed) {
            return;
        }
        on_error(MIC_BLOCKED.into());
        while !microphone_allowed(quit) {
            if quit.load(Ordering::Relaxed) {
                return;
            }
            nap(quit, Duration::from_secs(1));
        }
    }
    let mut started = Instant::now();
    let mut delivered = 0u64;
    let mut last_packet = Instant::now();
    let mut ever_open = false;
    let mut failing_since: Option<Instant> = None;
    let mut reported = false;
    while !quit.load(Ordering::Relaxed) {
        let device = default_device(source);
        let opened = if device.is_some() { open(source) } else { Err(0) };
        let mut open = match opened {
            Ok(o) => o,
            Err(status) => {
                let since = *failing_since.get_or_insert_with(Instant::now);
                if !reported && (status == 0 && !ever_open || since.elapsed() >= GRACE) {
                    on_error(describe_mac(status, source));
                    reported = true;
                }
                nap(quit, Duration::from_millis(500));
                continue;
            }
        };
        ever_open = true;
        failing_since = None;
        reported = false;
        let mut polls = 0u32;
        let mut ran = false;
        let opened_at = Instant::now();
        while !quit.load(Ordering::Relaxed) {
            std::thread::sleep(POLL);
            let mut block = open.take();
            polls += 1;
            let moved = polls.is_multiple_of(100) && default_device(source) != device;
            let now = Instant::now();
            if !block.is_empty() {
                last_packet = now;
            } else {
                match pace(now - started, now - last_packet, delivered) {
                    Pace::Pad(n) => block.resize(n as usize, 0.0),
                    Pace::Rebase => {
                        started = now - Duration::from_secs_f64(delivered as f64 / f64::from(RATE));
                    }
                }
            }
            if !block.is_empty() {
                delivered += block.len() as u64;
                on_samples(block);
            }
            if moved {
                tracing::info!("{source:?} audio: the default device changed, reopening");
                break;
            }
            if polls.is_multiple_of(100) {
                if open.stream.rate_changed() {
                    tracing::info!("{source:?} audio: the sample rate changed, reopening");
                    break;
                }
                let running = open.stream.running();
                let stalled = source == Source::Mic && now - last_packet.max(opened_at) > MIC_STALL;
                if ran && !running || stalled {
                    tracing::warn!("{source:?} audio stream lost, reopening");
                    break;
                }
                ran |= running;
            }
        }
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
                objc2::rc::autoreleasepool(|_| run(source, &flag, &mut on_samples, &on_error));
            })?;
        Ok(Self { quit, thread: Some(thread) })
    }

    pub fn request_stop(&self) {
        self.quit.store(true, Ordering::Relaxed);
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.request_stop();
        let Some(t) = self.thread.take() else { return };
        let asked = Instant::now();
        while !t.is_finished() {
            if asked.elapsed() > STOP_WAIT {
                tracing::warn!("CoreAudio does not let go of the stream yet, not waiting for it");
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = t.join();
    }
}
