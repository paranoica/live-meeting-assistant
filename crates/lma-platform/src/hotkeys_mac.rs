use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use dispatch2::DispatchQueue;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use super::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, code_name};

static MANAGER: OnceLock<Option<GlobalHotKeyManager>> = OnceLock::new();
static HELD: Mutex<Vec<HotKey>> = Mutex::new(Vec::new());

pub fn keyboard_layouts() -> Vec<isize> {
    Vec::new()
}

pub fn types_a_character(_mods: u32, _vk: u32) -> bool {
    false
}

type Actions<T> = Arc<Mutex<HashMap<u32, T>>>;

pub struct HotkeyThread<T> {
    actions: Actions<T>,
}

fn hot_key((mods, vk): (u32, u32)) -> Option<HotKey> {
    let code: Code = code_name(vk)?.parse().ok()?;
    let mut m = Modifiers::empty();
    for (bit, name) in [
        (MOD_CONTROL, Modifiers::CONTROL),
        (MOD_ALT, Modifiers::ALT),
        (MOD_SHIFT, Modifiers::SHIFT),
        (MOD_WIN, Modifiers::META),
    ] {
        if mods & bit != 0 {
            m |= name;
        }
    }
    Some(HotKey::new(Some(m), code))
}

fn swap(keys: &[Option<HotKey>]) -> Vec<bool> {
    let manager = MANAGER.get_or_init(|| {
        GlobalHotKeyManager::new().map_err(|e| tracing::warn!("global hotkeys: {e}")).ok()
    });
    let Some(manager) = manager else { return vec![false; keys.len()] };
    let mut held = HELD.lock().expect("hotkeys lock");
    for k in held.drain(..) {
        let _ = manager.unregister(k);
    }
    keys.iter()
        .map(|k| {
            let ok = k.is_some_and(|k| manager.register(k).is_ok());
            if ok {
                held.extend(*k);
            }
            ok
        })
        .collect()
}

impl<T: Clone + Send + 'static> HotkeyThread<T> {
    pub fn spawn(on_hit: impl Fn(T) + Send + 'static) -> std::io::Result<Self> {
        let actions: Actions<T> = Actions::default();
        let theirs = actions.clone();
        let on_hit = Mutex::new(on_hit);
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state() != HotKeyState::Pressed {
                return;
            }
            let what = theirs.lock().expect("hotkeys lock").get(&e.id()).cloned();
            if let Some(what) = what {
                on_hit.lock().expect("hotkeys lock")(what);
            }
        }));
        Ok(Self { actions })
    }

    pub fn set(&self, keys: Vec<((u32, u32), T)>) -> Vec<bool> {
        let n = keys.len();
        let wanted: Vec<Option<HotKey>> = keys.iter().map(|(k, _)| hot_key(*k)).collect();
        let mut actions = HashMap::new();
        for (key, (_, what)) in wanted.iter().zip(keys) {
            if let Some(k) = key {
                actions.entry(k.id()).or_insert(what);
            }
        }
        *self.actions.lock().expect("hotkeys lock") = actions;
        let (tx, rx) = mpsc::channel();
        DispatchQueue::main().exec_async(move || {
            let _ = tx.send(swap(&wanted));
        });
        rx.recv_timeout(Duration::from_secs(120)).unwrap_or_else(|_| vec![false; n])
    }
}

impl<T> Drop for HotkeyThread<T> {
    fn drop(&mut self) {
        self.actions.lock().expect("hotkeys lock").clear();
        DispatchQueue::main().exec_async(|| {
            swap(&[]);
        });
    }
}
