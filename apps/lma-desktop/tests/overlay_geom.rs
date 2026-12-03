use std::path::PathBuf;
use std::process::Command;

// Runs the overlay panel geometry clamp regression (ui/geom_clamp.test.mjs),
// which extracts and exercises the real clampGeom() from overlay.html.
// Skips, not fails, where node is absent, so a node-less checkout still goes green.
#[test]
fn overlay_geometry_clamp_matches_spec() {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("ui")
        .join("geom_clamp.test.mjs");
    assert!(script.exists(), "missing {}", script.display());

    let out = match Command::new("node").arg(&script).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("SKIP overlay_geometry_clamp_matches_spec: node not found on PATH");
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };

    assert!(
        out.status.success(),
        "geometry clamp test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}
