const MOD_ALT: u32 = 0x1;
const MOD_CONTROL: u32 = 0x2;
const MOD_SHIFT: u32 = 0x4;
const MOD_WIN: u32 = 0x8;

pub fn parse_gtk_accel(accel: &str) -> Option<(u32, u32)> {
    let mut rest = accel.trim();
    let mut mods = 0;
    while let Some(after) = rest.strip_prefix('<') {
        let end = after.find('>')?;
        mods |= match after[..end].to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "primary" => MOD_CONTROL,
            "alt" | "mod1" => MOD_ALT,
            "shift" => MOD_SHIFT,
            "super" | "mod4" | "meta" => MOD_WIN,
            _ => return None,
        };
        rest = &after[end + 1..];
    }
    let (vk, function) = key_code(rest)?;
    let typing = mods & !MOD_SHIFT == 0;
    (function || !typing).then_some((mods, vk))
}

fn key_code(name: &str) -> Option<(u32, bool)> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let c = c.to_ascii_uppercase();
        return (c.is_ascii_uppercase() || c.is_ascii_digit()).then_some((c as u32, false));
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some((0x6F + n, true));
    }
    let vk = match name {
        "space" => 0x20,
        "Return" => 0x0D,
        "Escape" => 0x1B,
        "Tab" => 0x09,
        "BackSpace" => 0x08,
        "Delete" => 0x2E,
        "Insert" => 0x2D,
        "Home" => 0x24,
        "End" => 0x23,
        "Page_Up" => 0x21,
        "Page_Down" => 0x22,
        "Left" => 0x25,
        "Up" => 0x26,
        "Right" => 0x27,
        "Down" => 0x28,
        "equal" | "plus" => 0xBB,
        "minus" => 0xBD,
        "comma" => 0xBC,
        "period" => 0xBE,
        "semicolon" => 0xBA,
        "slash" => 0xBF,
        "grave" => 0xC0,
        "bracketleft" => 0xDB,
        "backslash" => 0xDC,
        "bracketright" => 0xDD,
        "apostrophe" => 0xDE,
        _ => return None,
    };
    Some((vk, false))
}

#[cfg(any(target_os = "macos", test))]
fn code_name(vk: u32) -> Option<String> {
    let name = match vk {
        0x41..=0x5A => return Some(format!("Key{}", char::from(vk as u8))),
        0x30..=0x39 => return Some(format!("Digit{}", char::from(vk as u8))),
        0x70..=0x87 => return Some(format!("F{}", vk - 0x6F)),
        0x20 => "Space",
        0x0D => "Enter",
        0x1B => "Escape",
        0x09 => "Tab",
        0x08 => "Backspace",
        0x2E => "Delete",
        0x2D => "Insert",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x25 => "ArrowLeft",
        0x26 => "ArrowUp",
        0x27 => "ArrowRight",
        0x28 => "ArrowDown",
        0xBB => "Equal",
        0xBD => "Minus",
        0xBC => "Comma",
        0xBE => "Period",
        0xBA => "Semicolon",
        0xBF => "Slash",
        0xC0 => "Backquote",
        0xDB => "BracketLeft",
        0xDC => "Backslash",
        0xDD => "BracketRight",
        0xDE => "Quote",
        _ => return None,
    };
    Some(name.to_owned())
}

#[cfg(target_os = "macos")]
#[path = "hotkeys_mac.rs"]
mod mac;

#[cfg(target_os = "macos")]
pub use mac::{HotkeyThread, keyboard_layouts, types_a_character};

#[cfg(windows)]
pub use imp::{HotkeyThread, keyboard_layouts, types_a_character, types_with};

#[cfg(windows)]
mod imp {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyboardLayoutList, HKL, HOT_KEY_MODIFIERS, MAPVK_VK_TO_VSC, MOD_NOREPEAT,
        MapVirtualKeyExW, RegisterHotKey, ToUnicodeEx, UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY, WM_QUIT,
    };

    use super::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};

    pub fn types_with(layout: isize, mods: u32, vk: u32) -> bool {
        if mods & (MOD_CONTROL | MOD_ALT) != MOD_CONTROL | MOD_ALT || mods & MOD_WIN != 0 {
            return false;
        }
        let hkl = HKL(layout as *mut core::ffi::c_void);
        let mut state = [0u8; 256];
        state[0x11] = 0x80;
        state[0x12] = 0x80;
        if mods & MOD_SHIFT != 0 {
            state[0x10] = 0x80;
        }
        let scan = unsafe { MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC, Some(hkl)) };
        let mut out = [0u16; 8];
        unsafe { ToUnicodeEx(vk, scan, &state, &mut out, 0x4, Some(hkl)) != 0 }
    }

    pub fn keyboard_layouts() -> Vec<isize> {
        let n = unsafe { GetKeyboardLayoutList(None) }.max(0) as usize;
        let mut layouts = vec![HKL::default(); n];
        let got = unsafe { GetKeyboardLayoutList(Some(&mut layouts)) }.max(0) as usize;
        layouts.truncate(got);
        layouts.into_iter().map(|l| l.0 as isize).collect()
    }

    pub fn types_a_character(mods: u32, vk: u32) -> bool {
        keyboard_layouts().into_iter().any(|l| types_with(l, mods, vk))
    }

    type Request<T> = (Vec<((u32, u32), T)>, mpsc::Sender<Vec<bool>>);

    pub struct HotkeyThread<T> {
        thread: u32,
        inbox: Arc<Mutex<Option<Request<T>>>>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    fn release(held: usize) {
        for id in 1..=held {
            let _ = unsafe { UnregisterHotKey(None, id as i32) };
        }
    }

    fn register<T>(keys: &[((u32, u32), T)]) -> Vec<bool> {
        keys.iter()
            .enumerate()
            .map(|(i, &((mods, vk), _))| {
                let how = HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT;
                unsafe { RegisterHotKey(None, i as i32 + 1, how, vk) }.is_ok()
            })
            .collect()
    }

    impl<T: Clone + Send + 'static> HotkeyThread<T> {
        pub fn spawn(on_hit: impl Fn(T) + Send + 'static) -> std::io::Result<Self> {
            let inbox: Arc<Mutex<Option<Request<T>>>> = Arc::new(Mutex::new(None));
            let theirs = inbox.clone();
            let (ready_tx, ready_rx) = mpsc::channel();
            let join = std::thread::Builder::new().name("hotkeys".into()).spawn(move || {
                let mut msg = MSG::default();
                let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
                let _ = ready_tx.send(unsafe { GetCurrentThreadId() });
                let mut held: Vec<((u32, u32), T)> = Vec::new();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                    match msg.message {
                        WM_HOTKEY => {
                            let l = msg.lParam.0 as u32;
                            let pressed = (l & 0xFFFF, l >> 16);
                            let hit = msg.wParam.0.checked_sub(1).and_then(|i| held.get(i));
                            if let Some(((mods, vk), what)) = hit
                                && (mods & 0xF, *vk) == pressed
                            {
                                on_hit(what.clone());
                            }
                        }
                        WM_APP => {
                            let Some((keys, reply)) = theirs.lock().expect("hotkeys lock").take()
                            else {
                                continue;
                            };
                            release(held.len());
                            let ok = register(&keys);
                            held = keys;
                            let _ = reply.send(ok);
                        }
                        _ => {}
                    }
                }
                release(held.len());
            })?;
            let thread = ready_rx
                .recv()
                .map_err(|_| std::io::Error::other("the hotkey thread did not start"))?;
            Ok(Self { thread, inbox, join: Some(join) })
        }

        pub fn set(&self, keys: Vec<((u32, u32), T)>) -> Vec<bool> {
            let n = keys.len();
            let (tx, rx) = mpsc::channel();
            *self.inbox.lock().expect("hotkeys lock") = Some((keys, tx));
            if unsafe { PostThreadMessageW(self.thread, WM_APP, WPARAM(0), LPARAM(0)) }.is_err() {
                return vec![false; n];
            }
            rx.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| vec![false; n])
        }
    }

    impl<T> Drop for HotkeyThread<T> {
        fn drop(&mut self) {
            let Some(j) = self.join.take() else { return };
            if j.is_finished() {
                let _ = j.join();
                return;
            }
            if unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
                let _ = j.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_gtk_accel as p;

    const ALT: u32 = 0x1;
    const CTRL: u32 = 0x2;
    const SHIFT: u32 = 0x4;
    const WIN: u32 = 0x8;

    #[test]
    fn the_default_shortcuts_map_to_windows_keys() {
        assert_eq!(p("<Control><Alt>space"), Some((CTRL | ALT, 0x20)));
        assert_eq!(p("<Control><Alt>s"), Some((CTRL | ALT, 0x53)));
        assert_eq!(p("<Control><Alt>S"), Some((CTRL | ALT, 0x53)));
        assert_eq!(p("<Control><Alt>a"), Some((CTRL | ALT, 0x41)));
        assert_eq!(p("<Control><Alt>z"), Some((CTRL | ALT, 0x5A)));
        assert_eq!(p("<Control><Alt>equal"), Some((CTRL | ALT, 0xBB)));
        assert_eq!(p("<Control><Alt>minus"), Some((CTRL | ALT, 0xBD)));
        assert_eq!(p("<Control><Alt>bracketright"), Some((CTRL | ALT, 0xDD)));
        assert_eq!(p("<Control><Alt>bracketleft"), Some((CTRL | ALT, 0xDB)));
        assert_eq!(p("<Control><Alt>comma"), Some((CTRL | ALT, 0xBC)));
        assert_eq!(p("  <Control><Alt>v  "), Some((CTRL | ALT, 0x56)));
    }

    #[test]
    fn modifier_spellings_digits_function_and_arrow_keys() {
        assert_eq!(p("<Primary><Shift>0"), Some((CTRL | SHIFT, 0x30)));
        assert_eq!(p("<ctrl><ALT>9"), Some((CTRL | ALT, 0x39)));
        assert_eq!(p("<Mod1><Mod4>period"), Some((ALT | WIN, 0xBE)));
        assert_eq!(p("<Super>Left"), Some((WIN, 0x25)));
        assert_eq!(p("<Meta>Down"), Some((WIN, 0x28)));
        assert_eq!(p("<Control>F1"), Some((CTRL, 0x70)));
        assert_eq!(p("<Control>F24"), Some((CTRL, 0x87)));
        assert_eq!(p("F9"), Some((0, 0x78)), "a bare function key is fine");
        assert_eq!(p("<Control><Control>x"), Some((CTRL, 0x58)));
    }

    #[test]
    fn every_key_we_accept_has_a_mac_key_name() {
        let name = |accel: &str| super::code_name(p(accel).unwrap().1).unwrap();
        for (accel, code) in [
            ("<Control><Alt>a", "KeyA"),
            ("<Control><Alt>z", "KeyZ"),
            ("<Control>0", "Digit0"),
            ("<Control>9", "Digit9"),
            ("F1", "F1"),
            ("F24", "F24"),
            ("<Control><Alt>space", "Space"),
            ("<Control>Return", "Enter"),
            ("<Control>Page_Down", "PageDown"),
            ("<Control>Left", "ArrowLeft"),
            ("<Control><Alt>equal", "Equal"),
            ("<Control><Alt>bracketright", "BracketRight"),
            ("<Control>grave", "Backquote"),
            ("<Control>apostrophe", "Quote"),
        ] {
            assert_eq!(name(accel), code, "{accel}");
        }
        assert_eq!(super::code_name(0x07), None);
    }

    #[test]
    fn anything_unclear_is_refused() {
        for bad in [
            "",
            "   ",
            "<Control><Alt>",
            "<Control><Alt>nosuchkey",
            "<Hyper>a",
            "<Control",
            "Control>a",
            "<Control><Alt>F0",
            "<Control><Alt>F25",
            "<Control><Alt>ab",
            "<Control><Alt>я",
            "a",
            "<Shift>a",
            "space",
        ] {
            assert_eq!(p(bad), None, "{bad:?}");
        }
    }
}
