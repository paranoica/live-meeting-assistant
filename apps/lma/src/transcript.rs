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

    /// Timestamped text for the model, newest last. When the whole meeting does not fit in
    /// `max_chars`, the oldest segments are left out and the text says so.
    pub fn render(&self, max_chars: usize) -> String {
        let mut lines: Vec<String> = Vec::new();
        let mut used = 0;
        let mut omitted = false;
        for seg in self.segments.iter().rev() {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn t(secs: u64) -> Duration {
        Duration::from_secs(secs)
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
}
