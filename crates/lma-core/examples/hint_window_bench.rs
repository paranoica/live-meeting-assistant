use std::path::{Path, PathBuf};

use lma_core::transcript::looks_like_question;

type Seg = (u64, bool, String);

fn parse_line(line: &str) -> Option<Seg> {
    let rest = line.trim().strip_prefix('[')?;
    let (ts, rest) = rest.split_once("] ")?;
    let mut parts = ts.split(':');
    let h: u64 = parts.next()?.trim().parse().ok()?;
    let m: u64 = parts.next()?.trim().parse().ok()?;
    let s: u64 = parts.next()?.trim().parse().ok()?;
    let rest = rest.strip_prefix("**")?;
    let (who, text) = rest.split_once(":** ")?;
    let is_them = !who.trim().eq_ignore_ascii_case("me");
    let text = text.trim();
    (!text.is_empty()).then(|| (h * 3600 + m * 60 + s, is_them, text.to_owned()))
}

fn load(path: &Path) -> Vec<Seg> {
    std::fs::read_to_string(path).unwrap_or_default().lines().filter_map(parse_line).collect()
}

fn evaluate(segs: &[Seg], j: usize, secs: u64, min_segs: usize) -> (Option<usize>, usize, u64) {
    let anchor = segs[j].0;
    let cutoff = anchor.saturating_sub(secs);
    let min_start = (j + 1).saturating_sub(min_segs);
    let (mut picked, mut qcount, mut min_at) = (None, 0usize, anchor);
    for i in (0..=j).rev() {
        let (at, is_them, text) = &segs[i];
        if i < min_start && *at < cutoff {
            break;
        }
        min_at = *at;
        if *is_them && looks_like_question(text) {
            qcount += 1;
            if picked.is_none() {
                picked = Some(i);
            }
        }
    }
    (picked, qcount, anchor.saturating_sub(min_at))
}

#[derive(Default, Clone, Copy)]
struct Tally {
    moments: u64,
    hits: u64,
    q_in_window: u64,
    span: u64,
}

fn find_transcripts(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else { return out };
    for e in entries.flatten() {
        let p = e.path().join("transcript.md");
        if std::fs::metadata(&p).map(|m| m.len() > 0).unwrap_or(false) {
            out.push(p);
        }
    }
    out
}

fn main() {
    let secs_grid = [15u64, 30, 45, 60, 90, 120];
    let min_grid = [1usize, 2, 3, 5];

    let roots: Vec<PathBuf> = {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.is_empty() {
            let home = std::env::var("HOME").unwrap_or_default();
            vec![
                PathBuf::from(&home).join(".local/share/sidepanel/sessions"),
                PathBuf::from(&home).join(".local/share/lma/sessions"),
            ]
        } else {
            args.into_iter().map(PathBuf::from).collect()
        }
    };

    let files: Vec<PathBuf> = roots.iter().flat_map(|r| find_transcripts(r)).collect();
    let sessions: Vec<Vec<Seg>> = files.iter().map(|p| load(p)).collect();

    let total_them_q: usize = sessions
        .iter()
        .flat_map(|s| s.iter())
        .filter(|(_, them, t)| *them && looks_like_question(t))
        .count();
    println!(
        "sessions: {}, question-moments (Them, looks-like-question): {}\n",
        sessions.iter().filter(|s| !s.is_empty()).count(),
        total_them_q
    );
    if total_them_q == 0 {
        println!(
            "no question-moments found; point the example at a sessions directory with real calls"
        );
        return;
    }

    println!(
        "{:>5} {:>7} {:>8} {:>7} {:>13} {:>11}",
        "secs", "min_seg", "moments", "miss%", "avg_q_in_win", "avg_span_s"
    );
    for &secs in &secs_grid {
        for &min_segs in &min_grid {
            let mut t = Tally::default();
            for segs in &sessions {
                let qidx: Vec<usize> = (0..segs.len())
                    .filter(|&i| segs[i].1 && looks_like_question(&segs[i].2))
                    .collect();
                for (k, &q) in qidx.iter().enumerate() {
                    let next_q = qidx.get(k + 1).copied().unwrap_or(segs.len());
                    let p = next_q - 1;
                    t.moments += 1;
                    let (picked, qcount, span) = evaluate(segs, p, secs, min_segs);
                    if picked == Some(q) {
                        t.hits += 1;
                    }
                    t.q_in_window += qcount as u64;
                    t.span += span;
                }
            }
            let moments = t.moments.max(1);
            let miss = 100.0 * (t.moments - t.hits) as f64 / moments as f64;
            let avg_q = t.q_in_window as f64 / moments as f64;
            let avg_span = t.span as f64 / moments as f64;
            println!(
                "{secs:>5} {min_segs:>7} {:>8} {miss:>6.1} {avg_q:>13.2} {avg_span:>11.1}",
                t.moments
            );
        }
    }
}
