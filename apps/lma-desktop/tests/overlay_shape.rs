use std::path::PathBuf;
use std::process::Command;

fn node(script: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui").join(script);
    assert!(path.exists(), "missing {}", path.display());
    let out = match Command::new("node").arg(&path).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("SKIP {script}: node not found on PATH");
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };
    assert!(
        out.status.success(),
        "{script} failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn the_window_shape_covers_what_the_overlay_draws() {
    node("shape_rects.test.mjs");
}

#[test]
fn only_the_parts_meant_for_the_mouse_take_clicks() {
    node("click_rects.test.mjs");
}

#[test]
fn the_warm_up_splash_follows_the_backend_whichever_comes_first() {
    node("boot_race.test.mjs");
}
