//! Incremental Server-Sent Events parser that tolerates arbitrary chunk boundaries.

/// One dispatched SSE event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Feeds raw bytes, yields complete events. Bytes are buffered until a full line arrives, so a
/// multi-byte UTF-8 character split across two network chunks is never decoded in halves.
#[derive(Debug, Default)]
pub struct SseParser {
    pending: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
}

const MAX_LINE: usize = 4 * 1024 * 1024;

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes and returns every event they complete.
    ///
    /// # Errors
    /// Returns an error when a single line grows past 4 MiB (a broken or hostile stream).
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, String> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.pending.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line).into_owned();
            if let Some(event) = self.feed_line(&line) {
                out.push(event);
            }
        }
        if self.pending.len() > MAX_LINE {
            return Err("SSE line exceeds 4 MiB".into());
        }
        Ok(out)
    }

    /// Flushes an event left without its trailing blank line when the stream ends.
    pub fn finish(&mut self) -> Option<SseEvent> {
        if !self.pending.is_empty() {
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.pending)).into_owned();
            if let Some(event) = self.feed_line(line.trim_end_matches('\r')) {
                return Some(event);
            }
        }
        self.dispatch()
    }

    fn feed_line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => self.data.push(value.to_owned()),
            _ => {}
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseEvent> {
        let event = self.event.take();
        if self.data.is_empty() {
            return None;
        }
        let data = std::mem::take(&mut self.data).join("\n");
        Some(SseEvent { event, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(chunks: &[&[u8]]) -> Vec<SseEvent> {
        let mut p = SseParser::new();
        let mut out = Vec::new();
        for c in chunks {
            out.extend(p.push(c).unwrap());
        }
        out.extend(p.finish());
        out
    }

    #[test]
    fn named_event_with_data() {
        let got = all(&[b"event: ping\ndata: {}\n\n"]);
        assert_eq!(got, vec![SseEvent { event: Some("ping".into()), data: "{}".into() }]);
    }

    #[test]
    fn event_split_across_every_byte_boundary() {
        let raw = "event: a\r\ndata: привет\r\n\r\ndata: two\n\n".as_bytes();
        let chunks: Vec<&[u8]> = raw.chunks(1).collect();
        let got = all(&chunks);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].data, "привет");
        assert_eq!(got[0].event.as_deref(), Some("a"));
        assert_eq!(got[1].event, None);
        assert_eq!(got[1].data, "two");
    }

    #[test]
    fn multi_line_data_is_joined_with_newline() {
        let got = all(&[b"data: a\ndata: b\n\n"]);
        assert_eq!(got[0].data, "a\nb");
    }

    #[test]
    fn comments_and_unknown_fields_are_ignored() {
        let got = all(&[b": keepalive\nid: 7\nretry: 10\ndata: x\n\n"]);
        assert_eq!(got, vec![SseEvent { event: None, data: "x".into() }]);
    }

    #[test]
    fn blank_lines_without_data_dispatch_nothing_and_reset_event_name() {
        let got = all(&[b"event: lost\n\n\ndata: y\n\n"]);
        assert_eq!(got, vec![SseEvent { event: None, data: "y".into() }]);
    }

    #[test]
    fn unterminated_last_event_is_flushed_on_finish() {
        let got = all(&[b"data: [DONE]"]);
        assert_eq!(got[0].data, "[DONE]");
    }

    #[test]
    fn data_without_space_after_colon_keeps_value() {
        let got = all(&[b"data:{\"a\":1}\n\n"]);
        assert_eq!(got[0].data, "{\"a\":1}");
    }

    #[test]
    fn empty_input_yields_nothing() {
        assert!(all(&[b""]).is_empty());
    }

    #[test]
    fn oversized_line_is_an_error() {
        let mut p = SseParser::new();
        let big = vec![b'a'; MAX_LINE + 1];
        assert!(p.push(&big).is_err());
    }
}
