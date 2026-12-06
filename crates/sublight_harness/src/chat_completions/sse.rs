//! Extracts `data:` payloads from a server-sent event body.
//!
//! Each `data:` line is one payload. Chat Completions servers put each chunk on a single line, and
//! some omit the blank line that ends an event, so waiting for it would stall the stream. Comments,
//! other fields and blank lines are skipped.

/// The longest unfinished line kept. A chunk is far shorter; a longer line means the body is not an
/// event stream, and keeping it would hold the whole body in memory.
const MAX_PENDING_LINE: usize = 16 * 1024 * 1024;

/// May precede the first line of a stream.
const BYTE_ORDER_MARK: &[u8] = "\u{FEFF}".as_bytes();

#[derive(Default)]
pub(crate) struct DataLines {
    pending: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct LineTooLong;

impl DataLines {
    /// Returns the payloads of the lines `bytes` completes. Bytes after the last newline wait for
    /// the next call, so splits inside a line or a UTF-8 sequence are harmless, until they outgrow
    /// [`MAX_PENDING_LINE`].
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<Vec<String>, LineTooLong> {
        let payloads = match bytes.iter().rposition(|byte| *byte == b'\n') {
            Some(last_newline) => {
                let mut complete = std::mem::take(&mut self.pending);
                complete.extend_from_slice(&bytes[..=last_newline]);
                self.pending.extend_from_slice(&bytes[last_newline + 1..]);
                complete
                    .split(|byte| *byte == b'\n')
                    .filter_map(data)
                    .collect()
            }
            None => {
                self.pending.extend_from_slice(bytes);
                Vec::new()
            }
        };
        if self.pending.len() > MAX_PENDING_LINE {
            return Err(LineTooLong);
        }
        Ok(payloads)
    }

    /// Returns the payload of an unterminated last line.
    pub(crate) fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.pending);
        data(&rest)
    }
}

fn data(line: &[u8]) -> Option<String> {
    let line = line.strip_prefix(BYTE_ORDER_MARK).unwrap_or(line);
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
