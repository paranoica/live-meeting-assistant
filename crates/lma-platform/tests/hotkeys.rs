#![cfg(windows)]

use std::sync::mpsc;
use std::time::Duration;

use lma_platform::hotkeys::HotkeyThread;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY,
};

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

fn next(rx: &mpsc::Receiver<usize>, wait_ms: u64) -> Option<usize> {
    rx.recv_timeout(Duration::from_millis(wait_ms)).ok()
}

#[test]
fn registered_keys_fire_by_index_and_follow_every_change() {
    let (tx, rx) = mpsc::channel();
    let keys = HotkeyThread::spawn(move |i| {
        let _ = tx.send(i);
    })
    .unwrap();

    assert_eq!(keys.set(vec![A, B]), vec![true, true]);
    press(A);
    assert_eq!(next(&rx, 2000), Some(0));
    press(B);
    assert_eq!(next(&rx, 2000), Some(1));

    assert_eq!(keys.set(vec![B]), vec![true]);
    press(A);
    assert_eq!(next(&rx, 500), None, "a dropped key no longer fires");
    press(B);
    assert_eq!(next(&rx, 2000), Some(0), "the index follows the new list");

    let other = HotkeyThread::spawn(|_| {}).unwrap();
    assert_eq!(other.set(vec![B, A]), vec![false, true], "a key held elsewhere is reported");
    drop(other);

    assert_eq!(keys.set(vec![]), Vec::<bool>::new());
    press(B);
    assert_eq!(next(&rx, 500), None, "an empty list lets every key go");

    assert_eq!(keys.set(vec![A]), vec![true], "a freed key can be taken again");
    drop(keys);
    let again = HotkeyThread::spawn(|_| {}).unwrap();
    assert_eq!(again.set(vec![A]), vec![true], "dropping the thread releases its keys");
}
