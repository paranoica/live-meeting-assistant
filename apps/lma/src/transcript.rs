//! The meeting transcript, kept in memory only.

use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub at: Duration,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Transcript {
    segments: Vec<Segment>,
}

impl Transcript {
    /// Appends a segment; blank text is dropped.
    pub fn push(&mut self, at: Duration, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        self.segments.push(Segment { at, text: text.to_owned() });
        true
    }

    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.segments.len()
    }

    /// The newest of the last `n` segments that reads as a question.
    pub fn last_question(&self, n: usize) -> Option<&str> {
        let start = self.segments.len().saturating_sub(n);
        self.segments[start..]
            .iter()
            .rev()
            .map(|s| s.text.as_str())
            .find(|t| looks_like_question(t))
    }

    /// Timestamped text for the model, newest last. When the whole meeting does not fit in
    /// `max_chars`, the oldest segments are left out and the text says so.
    #[cfg(test)]
    pub fn render(&self, max_chars: usize) -> String {
        self.render_since(max_chars, Duration::ZERO)
    }

    /// Like `render`, only for segments at or after `from` on the meeting clock.
    pub fn render_since(&self, max_chars: usize, from: Duration) -> String {
        let mut lines: Vec<String> = Vec::new();
        let mut used = 0;
        let mut omitted = false;
        for seg in self.segments.iter().rev().take_while(|s| s.at >= from) {
            let secs = seg.at.as_secs();
            let line =
                format!("[{:02}:{:02}:{:02}] {}", secs / 3600, secs / 60 % 60, secs % 60, seg.text);
            let cost = line.chars().count() + 1;
            if used + cost > max_chars {
                omitted = true;
                break;
            }
            used += cost;
            lines.push(line);
        }
        lines.reverse();
        let mut out = String::new();
        if omitted {
            out.push_str("[earlier part of the meeting omitted for length]\n");
        }
        out.push_str(&lines.join("\n"));
        out
    }
}

/// Whether a transcribed line reads as a question to answer. Speech recognition usually adds
/// the question mark; the opening words catch the lines where it did not.
pub fn looks_like_question(text: &str) -> bool {
    const OPENERS: &[&str] = &[
        "что",
        "как",
        "почему",
        "зачем",
        "когда",
        "где",
        "куда",
        "кто",
        "какой",
        "какая",
        "какое",
        "какие",
        "каким",
        "сколько",
        "чем",
        "расскажите",
        "расскажи",
        "объясните",
        "объясни",
        "можете",
        "можешь",
        "what",
        "why",
        "how",
        "when",
        "where",
        "who",
        "which",
        "tell",
        "explain",
        "describe",
        "could",
        "can",
    ];
    let t = text.trim();
    let first =
        t.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()).map(str::to_lowercase);
    match first {
        None => false,
        Some(word) => t.ends_with('?') || OPENERS.contains(&word.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn only_the_recent_window_is_sent() {
        let mut tr = Transcript::default();
        for (at, text) in [(10, "old"), (59, "edge before"), (60, "edge"), (100, "new")] {
            tr.push(t(at), text);
        }
        let out = tr.render_since(10_000, t(60));
        assert!(out.contains("edge") && out.contains("new"), "{out}");
        assert!(!out.contains("old") && !out.contains("edge before"), "{out}");
        assert!(!out.contains("omitted"), "a chosen window is not an omission: {out}");
        assert_eq!(tr.render_since(10_000, t(0)), tr.render(10_000));
        assert_eq!(tr.render_since(10_000, t(500)), "", "nothing said in the window");
    }

    #[test]
    fn blank_segments_are_dropped() {
        let mut tr = Transcript::default();
        assert!(!tr.push(t(0), "   "));
        assert!(!tr.push(t(0), ""));
        assert_eq!(tr.len(), 0);
    }

    #[test]
    fn render_is_chronological_with_timestamps() {
        let mut tr = Transcript::default();
        tr.push(t(5), "first");
        tr.push(t(3725), "second");
        assert_eq!(tr.render(1000), "[00:00:05] first\n[01:02:05] second");
    }

    #[test]
    fn render_keeps_the_newest_and_marks_the_cut() {
        let mut tr = Transcript::default();
        tr.push(t(1), "old old old");
        tr.push(t(2), "new");
        let out = tr.render(20);
        assert_eq!(out, "[earlier part of the meeting omitted for length]\n[00:00:02] new");
    }

    #[test]
    fn render_of_empty_transcript_is_empty() {
        assert_eq!(Transcript::default().render(100), "");
    }

    #[test]
    fn render_exact_fit_is_not_marked() {
        let mut tr = Transcript::default();
        tr.push(t(0), "ab");
        let line_len = "[00:00:00] ab".len() + 1;
        assert!(!tr.render(line_len).contains("omitted"));
        assert!(tr.render(line_len - 1).contains("omitted"));
    }

    #[test]
    fn questions_are_recognised_in_both_languages() {
        for q in [
            "Чем процесс отличается от потока?",
            "what is a mutex",
            "Расскажите про свой опыт",
            "Почему вы ушли",
            "  How would you scale it  ",
            "ok?",
        ] {
            assert!(looks_like_question(q), "{q}");
        }
        for not in [
            "",
            "[speech 2.0s, -21 dBFS]",
            "I think so.",
            "Хорошо, давайте дальше",
            "whatever works",
            "?",
        ] {
            assert!(!looks_like_question(not), "{not}");
        }
    }

    #[test]
    fn last_question_takes_the_newest_question_among_the_last_few() {
        let mut tr = Transcript::default();
        assert_eq!(tr.last_question(3), None);
        tr.push(t(1), "How old is the code?");
        tr.push(t(2), "Why Rust?");
        tr.push(t(3), "fine.");
        assert_eq!(tr.last_question(3), Some("Why Rust?"));
        assert_eq!(tr.last_question(1), None, "only the last segment is looked at");
        tr.push(t(4), "ok.");
        tr.push(t(5), "sure.");
        assert_eq!(tr.last_question(3), None, "an old question is not shown");
        tr.push(t(6), "[speech 2.0s, -21 dBFS]");
        assert_eq!(tr.last_question(3), None);
    }
}
