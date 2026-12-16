#![cfg(windows)]

use std::sync::mpsc;
use std::time::Duration;

use lma_platform::hotkeys::{HotkeyThread, types_with};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayoutList, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, KLF_NOTELLSHELL, LoadKeyboardLayoutW, SendInput, UnloadKeyboardLayout,
    VIRTUAL_KEY,
};
use windows::core::w;

const MODS: u32 = 0x1 | 0x2 | 0x4;
const A: (u32, u32) = (MODS, 0x7C);
const B: (u32, u32) = (MODS, 0x7D);

fn key(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                ..Default::default()
            },
        },
    }
}

fn press((_, vk): (u32, u32)) {
    let held = [0x11u16, 0x12, 0x10];
    let mut seq: Vec<INPUT> = held.iter().map(|&m| key(m, false)).collect();
    seq.push(key(vk as u16, false));
    seq.push(key(vk as u16, true));
    seq.extend(held.iter().rev().map(|&m| key(m, true)));
    let sent = unsafe { SendInput(&seq, std::mem::size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, seq.len(), "SendInput needs an interactive desktop");
}

fn next(rx: &mpsc::Receiver<&'static str>, wait_ms: u64) -> Option<&'static str> {
    rx.recv_timeout(Duration::from_millis(wait_ms)).ok()
}

#[test]
fn registered_keys_fire_by_index_and_follow_every_change() {
    let (tx, rx) = mpsc::channel();
    let keys = HotkeyThread::spawn(move |what: &'static str| {
        let _ = tx.send(what);
    })
    .unwrap();

    assert_eq!(keys.set(vec![(A, "ask"), (B, "solve")]), vec![true, true]);
    press(A);
    assert_eq!(next(&rx, 2000), Some("ask"));
    press(B);
    assert_eq!(next(&rx, 2000), Some("solve"));

    assert_eq!(keys.set(vec![(B, "record")]), vec![true]);
    press(A);
    assert_eq!(next(&rx, 500), None, "a dropped key no longer fires");
    press(B);
    assert_eq!(next(&rx, 2000), Some("record"), "a key carries its new command");

    let other = HotkeyThread::spawn(|_: &'static str| {}).unwrap();
    assert_eq!(
        other.set(vec![(B, "x"), (A, "y")]),
        vec![false, true],
        "a key held elsewhere is reported"
    );
    drop(other);

    assert_eq!(keys.set(vec![]), Vec::<bool>::new());
    press(B);
    assert_eq!(next(&rx, 500), None, "an empty list lets every key go");

    assert_eq!(keys.set(vec![(A, "ask")]), vec![true], "a freed key can be taken again");
    drop(keys);
    let again = HotkeyThread::spawn(|_: &'static str| {}).unwrap();
    assert_eq!(again.set(vec![(A, "ask")]), vec![true], "dropping the thread releases its keys");
}

fn layouts() -> Vec<isize> {
    let n = unsafe { GetKeyboardLayoutList(None) }.max(0) as usize;
    let mut list = vec![HKL::default(); n];
    let got = unsafe { GetKeyboardLayoutList(Some(&mut list)) }.max(0) as usize;
    list[..got].iter().map(|h| h.0 as isize).collect()
}

struct Borrowed(Vec<isize>);

impl Drop for Borrowed {
    fn drop(&mut self) {
        for &h in &self.0 {
            let _ = unsafe { UnloadKeyboardLayout(HKL(h as *mut core::ffi::c_void)) };
        }
    }
}

#[test]
fn keys_that_altgr_types_with_are_spotted_per_layout() {
    let before = layouts();
    let load = |id| unsafe { LoadKeyboardLayoutW(id, KLF_NOTELLSHELL) }.unwrap().0 as isize;
    let german = load(w!("00000407"));
    let us = load(w!("00000409"));
    let polish = load(w!("00000415"));
    let _undo =
        Borrowed([german, us, polish].into_iter().filter(|h| !before.contains(h)).collect());
    let ctrl_alt = 0x1 | 0x2;
    assert!(types_with(german, ctrl_alt, 0x51), "AltGr+Q is @ on German");
    assert!(types_with(german, ctrl_alt, 0xDB), "AltGr+ß is a backslash on German");
    assert!(types_with(german, ctrl_alt, 0xBB), "AltGr++ is a tilde on German");
    assert!(!types_with(german, ctrl_alt, 0x53), "AltGr+S types nothing on German");
    assert!(!types_with(german, ctrl_alt | 0x8, 0x51), "with Win it is not AltGr");
    assert!(!types_with(german, 0x2, 0x51), "Ctrl alone is not AltGr");
    assert!(!types_with(german, ctrl_alt, 0x7C), "function keys type nothing");
    assert!(!types_with(us, ctrl_alt, 0x51), "US has no AltGr layer");
    assert!(!types_with(us, ctrl_alt, 0xDB));
    assert!(types_with(polish, ctrl_alt, 0x53), "AltGr+S is ś on Polish Programmers");
    for layout in [german, polish, us] {
        assert!(!types_with(layout, ctrl_alt, 0x20), "Ctrl+Alt+Space, the ask default, stays free");
    }
}
