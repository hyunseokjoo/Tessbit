// Watches relayed SSE bytes for the first non-empty output text delta. It reads
// only a copy of what passes through relay; the relayed bytes never change.
//
// ponytail: only the OpenAI Responses event `response.output_text.delta` counts
// as text, the format whose usage `usage import` reads. Other providers' streams
// stay unmeasured until one is configured.
const TEXT_DELTA: &[u8] = b"response.output_text.delta";
// Text delta events are small. Longer lines (whole-response metadata events) are
// skipped, so one request never buffers more than this.
const MAX_LINE: usize = 1 << 20;

#[derive(Default)]
pub(crate) struct FirstText {
    line: Vec<u8>,
    after_cr: bool,
    // The current event cannot be a text delta: another event name, or too long.
    skip: bool,
    data: Option<Vec<u8>>,
    found: bool,
}

impl FirstText {
    /// True only for the chunk that completes the first text delta event. Event
    /// and line boundaries may fall anywhere in or between chunks.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> bool {
        if self.found {
            return false;
        }
        for &byte in bytes {
            // SSE lines end in CRLF, LF or CR; a CRLF may be split across chunks.
            if std::mem::take(&mut self.after_cr) && byte == b'\n' {
                continue;
            }
            if byte == b'\r' || byte == b'\n' {
                self.after_cr = byte == b'\r';
                if self.end_line() {
                    self.found = true;
                    return true;
                }
            } else if self.line.len() < MAX_LINE {
                self.line.push(byte);
            } else {
                self.skip = true;
            }
        }
        false
    }

    fn end_line(&mut self) -> bool {
        let line = std::mem::take(&mut self.line);
        if line.is_empty() {
            let data = self.data.take();
            return !std::mem::take(&mut self.skip) && data.is_some_and(|data| is_text(&data));
        }
        let (name, value) = match line.iter().position(|&b| b == b':') {
            Some(colon) => {
                let value = &line[colon + 1..];
                (&line[..colon], value.strip_prefix(b" ").unwrap_or(value))
            }
            None => (&line[..], &[][..]),
        };
        match name {
            b"event" => self.skip |= value != TEXT_DELTA,
            b"data" if !self.skip => {
                let data = self.data.get_or_insert_with(Vec::new);
                if !data.is_empty() {
                    data.push(b'\n');
                }
                data.extend_from_slice(value);
                if data.len() > MAX_LINE {
                    self.skip = true;
                    self.data = None;
                }
            }
            _ => {}
        }
        false
    }
}

fn is_text(data: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Event {
        #[serde(rename = "type")]
        kind: String,
        delta: String,
    }
    serde_json::from_slice::<Event>(data)
        .is_ok_and(|event| event.kind.as_bytes() == TEXT_DELTA && !event.delta.is_empty())
}

#[cfg(test)]
mod tests {
    use super::FirstText;

    // The index of the chunk that completes the first text delta, if any.
    fn found(chunks: &[&[u8]]) -> Option<usize> {
        let mut watch = FirstText::default();
        chunks.iter().position(|chunk| watch.feed(chunk))
    }

    #[test]
    fn only_a_complete_nonempty_output_text_delta_counts() {
        let text: &[u8] = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\n";
        // Without an event line; dispatched only at the blank line.
        assert_eq!(found(&[text, b"\n"]), Some(1));
        assert_eq!(found(&[text]), None);
        // Comments, other event names and other delta types are not text.
        assert_eq!(
            found(&[b": ping\n\n", b"event: other\n", text, b"\n"]),
            None
        );
        assert_eq!(
            found(&[
                b"data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"a\"}\n\n"
            ]),
            None
        );
        // An oversized event is skipped without stopping the watch.
        let long = [b'x'; super::MAX_LINE + 1];
        assert_eq!(found(&[b"data: ", &long, b"\n\n", text, b"\n"]), Some(4));
        // Only the first text is reported.
        let mut watch = FirstText::default();
        assert!(watch.feed(&[text, b"\n"].concat()));
        assert!(!watch.feed(&[text, b"\n"].concat()));
    }
}
