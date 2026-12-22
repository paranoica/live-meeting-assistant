use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::NSWindow;
use objc2_core_graphics::{CGEvent, CGEventSource, CGEventSourceStateID, CGMouseButton};

use crate::shape::takes_mouse;

const POLL: Duration = Duration::from_millis(16);

#[derive(Default)]
struct Area {
    click: Vec<[i32; 4]>,
    origin: (f64, f64),
    taking: bool,
}

type Shared = Arc<(Mutex<Area>, Condvar)>;

pub struct ClickArea {
    window: usize,
    shared: Shared,
}

fn apply(window: usize, taking: bool) {
    DispatchQueue::main().exec_async(move || {
        let window = unsafe { &*(window as *const NSWindow) };
        window.setIgnoresMouseEvents(!taking);
    });
}

fn held() -> bool {
    [CGMouseButton::Left, CGMouseButton::Right]
        .into_iter()
        .any(|b| CGEventSource::button_state(CGEventSourceStateID::CombinedSessionState, b))
}

fn watch(window: usize, shared: &Shared) {
    let (area, changed) = &**shared;
    loop {
        {
            let mut a = area.lock().expect("click area lock");
            while a.click.is_empty() && !a.taking {
                a = changed.wait(a).expect("click area lock");
            }
            let at = CGEvent::location(CGEvent::new(None).as_deref());
            let (x, y) = ((at.x - a.origin.0).floor() as i32, (at.y - a.origin.1).floor() as i32);
            let taking = takes_mouse(&a.click, x, y, held(), a.taking);
            if taking != a.taking {
                a.taking = taking;
                apply(window, taking);
            }
        }
        std::thread::sleep(POLL);
    }
}

impl ClickArea {
    pub fn new(window: isize) -> Result<Self, String> {
        if window == 0 {
            return Err(String::from("no window"));
        }
        MainThreadMarker::new().ok_or("not on the main thread")?;
        let window = window as usize;
        unsafe { &*(window as *const NSWindow) }.setIgnoresMouseEvents(true);
        let shared = Shared::default();
        let theirs = shared.clone();
        std::thread::Builder::new()
            .name("click-area".into())
            .spawn(move || watch(window, &theirs))
            .map_err(|e| e.to_string())?;
        Ok(Self { window, shared })
    }

    pub fn set(&self, click: Vec<[i32; 4]>, origin: (f64, f64)) {
        let (area, changed) = &*self.shared;
        let mut a = area.lock().expect("click area lock");
        a.click = click;
        a.origin = origin;
        changed.notify_one();
    }

    pub fn window(&self) -> isize {
        self.window as isize
    }
}
