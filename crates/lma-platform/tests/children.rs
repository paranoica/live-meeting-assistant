#![cfg(any(target_os = "linux", windows))]

use std::io::BufRead;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use lma_platform::process::{OnParentDeath, spawn_tied};

const ROLE: &str = "LMA_TEST_PARENT_ROLE";

#[cfg(target_os = "linux")]
fn long_child() -> Command {
    let mut c = Command::new("sleep");
    c.arg("1000");
    c
}

#[cfg(windows)]
fn long_child() -> Command {
    let mut c = Command::new("ping");
    c.args(["-n", "1000", "127.0.0.1"]);
    c
}

#[cfg(target_os = "linux")]
fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| running(&stat))
}

#[cfg(target_os = "linux")]
fn running(stat: &str) -> bool {
    let state = stat.rsplit(')').next().and_then(|r| r.split_whitespace().next());
    !matches!(state, Some("Z" | "X"))
}

#[cfg(target_os = "linux")]
#[test]
fn a_process_being_reaped_is_not_running() {
    for state in ["Z", "X"] {
        assert!(!running(&format!("42 (sleep) {state} 1 42 42 0")), "{state}");
    }
    for state in ["R", "S", "D", "T"] {
        assert!(running(&format!("42 (sleep) {state} 1 42 42 0")), "{state}");
    }
    assert!(running("42 (a) Z b) S 1 42 42 0"), "the name may hold a bracket");
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .expect("tasklist");
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

#[cfg(target_os = "linux")]
fn reap(pid: u32) {
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}

#[cfg(windows)]
fn reap(pid: u32) {
    let _ = Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output();
}

#[test]
#[ignore = "runs only as the parent spawned by children_die_with_parent"]
fn parent_role() {
    let Ok(how) = std::env::var(ROLE) else { return };
    let mut cmd = long_child();
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    let mut child = match how.as_str() {
        "kill" => spawn_tied(&mut cmd, OnParentDeath::Kill),
        "term" => spawn_tied(&mut cmd, OnParentDeath::Term),
        _ => cmd.spawn(),
    }
    .expect("spawn the long child");
    println!("child {}", child.id());
    let _ = child.wait();
}

fn orphan_after_parent_killed(how: &str) -> (u32, bool) {
    let mut parent = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "parent_role", "--ignored", "--nocapture", "--test-threads=1"])
        .env(ROLE, how)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(parent.stdout.take().unwrap()).lines();
    let pid: u32 = lines
        .by_ref()
        .map_while(Result::ok)
        .find_map(|l| {
            let at = l.find("child ")?;
            l[at + 6..].split_whitespace().next()?.parse().ok()
        })
        .expect("the parent reports its child");
    let started = alive(pid);
    parent.kill().unwrap();
    parent.wait().unwrap();
    let began = Instant::now();
    while alive(pid) && began.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let survived = alive(pid);
    reap(pid);
    assert!(started, "the child {pid} ran while its parent lived");
    (pid, survived)
}

#[test]
fn children_die_with_parent() {
    for how in ["kill", "term"] {
        let (pid, survived) = orphan_after_parent_killed(how);
        assert!(!survived, "child {pid} ({how}) outlived its killed parent");
    }
    let (_, survived) = orphan_after_parent_killed("none");
    assert!(
        survived,
        "without the guard the orphan keeps running, so the check above means something"
    );
}

#[cfg(windows)]
#[test]
#[ignore = "runs only as the child spawned by a_tied_child_gets_no_console_window"]
fn console_role() {
    if std::env::var(ROLE).as_deref() != Ok("console") {
        return;
    }
    let h = unsafe { windows::Win32::System::Console::GetConsoleWindow() };
    println!("console window {}", !h.0.is_null());
}

#[cfg(windows)]
#[test]
fn a_tied_child_gets_no_console_window() {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "console_role", "--ignored", "--nocapture", "--test-threads=1"])
        .env(ROLE, "console")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = spawn_tied(&mut cmd, OnParentDeath::Kill).unwrap().wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("console window false"), "{said}");
}
