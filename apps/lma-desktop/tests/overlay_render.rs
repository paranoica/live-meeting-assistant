use std::path::PathBuf;
use std::process::Command;

#[test]
fn overlay_answer_render_matches_spec() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let script = ui.join("answer_render.test.mjs");
    assert!(script.exists(), "missing {}", script.display());

    if !ui.join("node_modules").join("jsdom").exists() {
        eprintln!(
            "SKIP overlay_answer_render_matches_spec: jsdom not installed (run `npm install` in {})",
            ui.display()
        );
        return;
    }

    let out = match Command::new("node").arg(&script).current_dir(&ui).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("SKIP overlay_answer_render_matches_spec: node not found on PATH");
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };

    assert!(
        out.status.success(),
        "answer render test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn overlay_notice_banner_matches_spec() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    if !ui.join("node_modules").join("jsdom").exists() {
        eprintln!("SKIP overlay_notice_banner_matches_spec: jsdom not installed");
        return;
    }
    let out = match Command::new("node").arg("notice_render.test.mjs").current_dir(&ui).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("SKIP overlay_notice_banner_matches_spec: node not found on PATH");
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };
    assert!(
        out.status.success(),
        "notice render test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn settings_page_tooltips_hotkey_slots_and_provider_rows_match_spec() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    if !ui.join("node_modules").join("jsdom").exists() {
        eprintln!(
            "SKIP settings_page_tooltips_hotkey_slots_and_provider_rows_match_spec: jsdom not installed"
        );
        return;
    }
    let out = match Command::new("node").arg("settings_ui.test.mjs").current_dir(&ui).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "SKIP settings_page_tooltips_hotkey_slots_and_provider_rows_match_spec: no node"
            );
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };
    assert!(
        out.status.success(),
        "settings ui test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn overlay_answer_stays_put_while_transcript_and_text_arrive() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    if !ui.join("node_modules").join("jsdom").exists() {
        eprintln!(
            "SKIP overlay_answer_stays_put_while_transcript_and_text_arrive: jsdom not installed"
        );
        return;
    }
    let out = match Command::new("node").arg("answer_anchor.test.mjs").current_dir(&ui).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "SKIP overlay_answer_stays_put_while_transcript_and_text_arrive: node not found on PATH"
            );
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };
    assert!(
        out.status.success(),
        "answer anchor test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn overlay_reading_modes_and_prompter_follow_the_speaker() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    if !ui.join("node_modules").join("jsdom").exists() {
        eprintln!(
            "SKIP overlay_reading_modes_and_prompter_follow_the_speaker: jsdom not installed"
        );
        return;
    }
    let out = match Command::new("node").arg("read_modes.test.mjs").current_dir(&ui).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "SKIP overlay_reading_modes_and_prompter_follow_the_speaker: node not found on PATH"
            );
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };
    assert!(
        out.status.success(),
        "reading modes test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn own_lines_stand_on_the_right_in_the_overlay_and_on_the_phone() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    if !ui.join("node_modules").join("jsdom").exists() {
        eprintln!(
            "SKIP own_lines_stand_on_the_right_in_the_overlay_and_on_the_phone: jsdom not installed"
        );
        return;
    }
    let out = match Command::new("node").arg("bubble_sides.test.mjs").current_dir(&ui).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "SKIP own_lines_stand_on_the_right_in_the_overlay_and_on_the_phone: node not found on PATH"
            );
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };
    assert!(
        out.status.success(),
        "bubble sides test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn overlay_fewer_effects_stops_animations() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    if !ui.join("node_modules").join("jsdom").exists() {
        eprintln!("SKIP overlay_fewer_effects_stops_animations: jsdom not installed");
        return;
    }
    let out = match Command::new("node").arg("effects.test.mjs").current_dir(&ui).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("SKIP overlay_fewer_effects_stops_animations: node not found on PATH");
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };
    assert!(
        out.status.success(),
        "fewer effects test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn overlay_question_box_reopens_while_it_is_closing() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    if !ui.join("node_modules").join("jsdom").exists() {
        eprintln!("SKIP overlay_question_box_reopens_while_it_is_closing: jsdom not installed");
        return;
    }
    let out = match Command::new("node").arg("question_box.test.mjs").current_dir(&ui).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "SKIP overlay_question_box_reopens_while_it_is_closing: node not found on PATH"
            );
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };
    assert!(
        out.status.success(),
        "question box test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn overlay_moves_by_the_row_with_the_label() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    if !ui.join("node_modules").join("jsdom").exists() {
        eprintln!("SKIP overlay_moves_by_the_row_with_the_label: jsdom not installed");
        return;
    }
    let out = match Command::new("node").arg("geom_drag.test.mjs").current_dir(&ui).output() {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("SKIP overlay_moves_by_the_row_with_the_label: node not found on PATH");
            return;
        }
        Err(e) => panic!("failed to launch node: {e}"),
    };
    assert!(
        out.status.success(),
        "panel drag test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}
