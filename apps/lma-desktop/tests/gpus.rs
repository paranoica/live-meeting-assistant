use std::process::Command;

fn count(exe: &std::path::Path) -> usize {
    let out = Command::new(exe).arg("gpus").output().expect("run gpus");
    assert!(out.status.success(), "{} gpus failed", exe.display());
    String::from_utf8_lossy(&out.stdout).trim().parse().expect("a number")
}

#[test]
fn gpus_counted_without_the_egui_binary() {
    let built = std::path::PathBuf::from(env!("CARGO_BIN_EXE_lma-desktop"));
    let reference = built.with_file_name("lma");
    if !reference.exists() {
        eprintln!("SKIP: no lma binary next to lma-desktop to compare with");
        return;
    }
    let alone = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gpus-alone");
    let _ = std::fs::remove_dir_all(&alone);
    std::fs::create_dir_all(&alone).unwrap();
    let exe = alone.join("lma-desktop");
    std::fs::hard_link(&built, &exe).or_else(|_| std::fs::copy(&built, &exe).map(|_| ())).unwrap();
    assert!(!alone.join("lma").exists());
    assert_eq!(count(&exe), count(&reference));
    let _ = std::fs::remove_dir_all(&alone);
}
