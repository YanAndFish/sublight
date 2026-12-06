//! Extracts `data:` payloads from a server-sent event body.
//!
//! Each `data:` line is one payload. Chat Completions servers put each chunk on a single line, and
//! some omit the blank line that ends an event, so waiting for it would stall the stream. Comments,
//! other fields and blank lines are skipped.

#[derive(Default)]
pub(crate) struct DataLines {
    pending: Vec<u8>,
}

impl DataLines {
    /// Returns the payloads of the lines `bytes` completes. Bytes after the last newline wait for
    /// the next call, so splits inside a line or a UTF-8 sequence are harmless.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let Some(last_newline) = self.pending.iter().rposition(|byte| *byte == b'\n') else {
            return Vec::new();
        };
        let complete: Vec<u8> = self.pending.drain(..=last_newline).collect();
        complete
            .split(|byte| *byte == b'\n')
            .filter_map(data)
            .collect()
    }

    /// Returns the payload of an unterminated last line.
    pub(crate) fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.pending);
        data(&rest)
    }
}

fn data(line: &[u8]) -> Option<String> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let payload = line.strip_prefix(b"data:")?;
    let payload = payload.strip_prefix(b" ").unwrap_or(payload);
    if payload.iter().all(u8::is_ascii_whitespace) {
        return None;
    }
    Some(String::from_utf8_lossy(payload).into_owned())
}

#[cfg(test)]
#[path = "sse_tests.rs"]
mod tests;
