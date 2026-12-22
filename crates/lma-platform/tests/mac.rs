#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use lma_platform::audio_in::{Capture, RATE, Source};
    use lma_platform::capture::{float_over_everything, hidden_from_capture, hide_from_capture};
    use lma_platform::clicks_mac::ClickArea;
    use lma_platform::hotkeys::{HotkeyThread, parse_gtk_accel};
    use lma_platform::screen::{Frame, capture};
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEventMask,
        NSPanel, NSScreen, NSWindowStyleMask,
    };
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGEvent, CGEventFlags, CGEventTapLocation, CGWarpMouseCursorPosition,
    };
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode};

    fn pump(app: &NSApplication, how_long: Duration) {
        let until = Instant::now() + how_long;
        while Instant::now() < until {
            let soon = NSDate::dateWithTimeIntervalSinceNow(0.01);
            let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&soon),
                unsafe { NSDefaultRunLoopMode },
                true,
            );
            if let Some(e) = event {
                app.sendEvent(&e);
            }
        }
    }

    fn panel(mtm: MainThreadMarker, x: f64, colour: &NSColor) -> Retained<NSPanel> {
        let w = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            CGRect {
                origin: CGPoint { x, y: 300.0 },
                size: CGSize { width: 200.0, height: 200.0 },
            },
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        unsafe { w.setReleasedWhenClosed(false) };
        w.setBackgroundColor(Some(colour));
        w.setHidesOnDeactivate(false);
        w.orderFrontRegardless();
        w
    }

    fn handle(w: &Retained<NSPanel>) -> isize {
        Retained::as_ptr(w) as isize
    }

    fn at(f: &Frame, scale: f64, x: f64, y: f64) -> [u8; 3] {
        let (px, py) = ((x * scale) as usize, (y * scale) as usize);
        let i = (py * f.width as usize + px) * 4;
        [f.rgba[i], f.rgba[i + 1], f.rgba[i + 2]]
    }

    fn reddish(p: [u8; 3]) -> bool {
        p[0] > 200 && p[1] < 90 && p[2] < 90
    }

    fn greenish(p: [u8; 3]) -> bool {
        p[1] > 200 && p[0] < 140 && p[2] < 90
    }

    fn a_hidden_window_is_missing_from_the_screenshot(app: &NSApplication, mtm: MainThreadMarker) {
        let red = panel(mtm, 200.0, &NSColor::redColor());
        let green = panel(mtm, 600.0, &NSColor::greenColor());
        for w in [&red, &green] {
            float_over_everything(handle(w)).unwrap();
        }
        pump(app, Duration::from_millis(500));
        let height = NSScreen::mainScreen(mtm).unwrap().frame().size.height;
        let width = NSScreen::mainScreen(mtm).unwrap().frame().size.width;
        let y = height - 400.0;

        let f = capture().unwrap();
        let scale = f64::from(f.width) / width;
        assert_eq!(f.rgba.len(), f.width as usize * f.height as usize * 4);
        assert!(reddish(at(&f, scale, 300.0, y)), "seen before hiding");
        assert!(greenish(at(&f, scale, 700.0, y)));
        assert!(!greenish(at(&f, scale, 810.0, y)), "just past the window");

        assert!(!hidden_from_capture(handle(&red)));
        hide_from_capture(handle(&red)).unwrap();
        assert!(hidden_from_capture(handle(&red)));
        assert!(!hidden_from_capture(handle(&green)), "only the window asked for changes");
        pump(app, Duration::from_millis(300));
        let f = capture().unwrap();
        assert!(!reddish(at(&f, scale, 300.0, y)), "hidden from the screenshot");
        assert!(greenish(at(&f, scale, 700.0, y)), "the other window stays");
        assert!(red.isVisible(), "still on the screen");
        assert!(hide_from_capture(0).is_err());
        red.close();
        green.close();
    }

    fn the_mouse_reaches_only_the_controls(app: &NSApplication, mtm: MainThreadMarker) {
        let w = panel(mtm, 200.0, &NSColor::blueColor());
        let height = NSScreen::mainScreen(mtm).unwrap().frame().size.height;
        let top = height - 500.0;
        std::mem::forget(w.clone());
        let area = ClickArea::new(handle(&w)).unwrap();
        assert!(w.ignoresMouseEvents(), "nothing to click yet");
        area.set(vec![[0, 0, 200, 50]], (200.0, top));
        let go = |x: f64, y: f64| {
            CGWarpMouseCursorPosition(CGPoint { x, y });
            pump(app, Duration::from_millis(200));
            !w.ignoresMouseEvents()
        };
        assert!(go(300.0, top + 25.0), "over the toolbar");
        assert!(!go(300.0, top + 100.0), "over the text below it");
        assert!(go(201.0, top + 1.0));
        assert!(!go(100.0, top + 25.0), "outside the window");
        assert!(go(300.0, top + 25.0));
        area.set(Vec::new(), (200.0, top));
        pump(app, Duration::from_millis(200));
        assert!(w.ignoresMouseEvents(), "focus off lets everything through");
        w.orderOut(None);
    }

    fn press(keycode: u16, flags: CGEventFlags) {
        for down in [true, false] {
            let e = CGEvent::new_keyboard_event(None, keycode, down).unwrap();
            CGEvent::set_flags(Some(&e), flags);
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&e));
        }
    }

    fn a_shortcut_fires_its_own_action_once(app: &NSApplication) {
        const S: u16 = 1;
        const A: u16 = 0;
        let both = CGEventFlags::MaskControl | CGEventFlags::MaskAlternate;
        let hits = Arc::new(Mutex::new(Vec::new()));
        let sink = hits.clone();
        let keys = Arc::new(
            HotkeyThread::spawn(move |what: &'static str| sink.lock().unwrap().push(what)).unwrap(),
        );
        let set = |list: Vec<(&str, &'static str)>| {
            let list = list.into_iter().map(|(a, w)| (parse_gtk_accel(a).unwrap(), w)).collect();
            let theirs = keys.clone();
            let t = std::thread::spawn(move || theirs.set(list));
            while !t.is_finished() {
                pump(app, Duration::from_millis(20));
            }
            t.join().unwrap()
        };
        let ok = set(vec![("<Control><Alt>s", "solve"), ("<Control><Alt>a", "ask")]);
        assert_eq!(ok, [true, true]);
        press(S, both);
        pump(app, Duration::from_millis(300));
        assert_eq!(*hits.lock().unwrap(), ["solve"]);
        press(S, CGEventFlags::MaskControl);
        pump(app, Duration::from_millis(300));
        assert_eq!(hits.lock().unwrap().len(), 1, "without Option it is another key");
        assert_eq!(set(vec![("<Control><Alt>a", "ask")]), [true]);
        press(S, both);
        press(A, both);
        pump(app, Duration::from_millis(300));
        assert_eq!(*hits.lock().unwrap(), ["solve", "ask"], "a released key is silent");
        assert!(set(Vec::new()).is_empty());
    }

    fn tone(path: &std::path::Path, hz: f32, secs: f32) {
        let n = (RATE as f32 * secs) as usize;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + n as u32 * 2).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&RATE.to_le_bytes());
        wav.extend_from_slice(&(RATE * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(n as u32 * 2).to_le_bytes());
        for i in 0..n {
            let s = (2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin() * 0.5;
            wav.extend_from_slice(&((s * f32::from(i16::MAX)) as i16).to_le_bytes());
        }
        std::fs::write(path, wav).unwrap();
    }

    fn power(x: &[f32], hz: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * hz / RATE as f32;
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for (i, s) in x.iter().enumerate() {
            re += s * (w * i as f32).cos();
            im += s * (w * i as f32).sin();
        }
        (re * re + im * im) / x.len().max(1) as f32
    }

    fn record(source: Source, during: impl FnOnce()) -> (Vec<f32>, Vec<String>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let (sink, errs) = (got.clone(), errors.clone());
        let cap = Capture::start(
            source,
            move |b| sink.lock().unwrap().extend(b),
            move |e| errs.lock().unwrap().push(e),
        )
        .unwrap();
        during();
        let t = Instant::now();
        drop(cap);
        assert!(t.elapsed() < Duration::from_secs(1), "stopping takes {:?}", t.elapsed());
        let samples = got.lock().unwrap().clone();
        let errors = errors.lock().unwrap().clone();
        (samples, errors)
    }

    fn about(n: usize, secs: f32) -> bool {
        let want = RATE as f32 * secs;
        (n as f32) > want * 0.75 && (n as f32) < want * 1.3
    }

    fn the_system_sound_is_heard_at_16_khz() {
        let wav = std::env::temp_dir().join(format!("sidepanel-tone-{}.wav", std::process::id()));
        tone(&wav, 1000.0, 2.0);
        let (heard, errors) = record(Source::System, || {
            std::thread::sleep(Duration::from_millis(700));
            assert!(
                std::process::Command::new("afplay").arg(&wav).status().unwrap().success(),
                "afplay"
            );
            std::thread::sleep(Duration::from_millis(300));
        });
        let _ = std::fs::remove_file(&wav);
        assert!(errors.is_empty(), "{errors:?}");
        let (on, off) = (power(&heard, 1000.0), power(&heard, 1700.0));
        assert!(on > 1.0 && on > off * 20.0, "1 kHz {on}, 1.7 kHz {off}, {} samples", heard.len());
    }

    fn silence_keeps_the_timeline() {
        let (heard, errors) = record(Source::System, || std::thread::sleep(Duration::from_secs(3)));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(about(heard.len(), 3.0), "{} samples in 3 s", heard.len());
    }

    fn the_microphone_delivers_in_real_time() {
        let (heard, errors) = record(Source::Mic, || std::thread::sleep(Duration::from_secs(3)));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(about(heard.len(), 3.0), "{} samples in 3 s", heard.len());
        assert!(heard.iter().any(|s| *s != 0.0), "only zeros from the microphone");
    }

    pub fn main() {
        let mtm = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
        let only = std::env::args().skip(1).find(|a| !a.starts_with('-'));
        let mut failed = 0;
        let mut ran = 0;
        let mut check = |name: &str, test: &mut dyn FnMut()| {
            if only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
                return;
            }
            ran += 1;
            let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test)).is_ok();
            println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
            failed += i32::from(!ok);
        };
        check("hidden_window", &mut || a_hidden_window_is_missing_from_the_screenshot(&app, mtm));
        check("mouse", &mut || the_mouse_reaches_only_the_controls(&app, mtm));
        check("shortcut", &mut || a_shortcut_fires_its_own_action_once(&app));
        check("system_sound", &mut the_system_sound_is_heard_at_16_khz);
        check("system_silence", &mut silence_keeps_the_timeline);
        check("microphone", &mut the_microphone_delivers_in_real_time);
        std::process::exit(if failed == 0 && ran > 0 { 0 } else { 1 });
    }
}
