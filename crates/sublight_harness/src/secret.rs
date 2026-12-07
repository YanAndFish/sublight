use std::fmt;

/// A credential. Its value is reachable only through [`Secret::expose`]; formatting prints a
/// placeholder.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

const REDACTED: &str = "<redacted>";

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether `text` repeats this key: whole, or, for a key of 16 characters or more, by its first
    /// 8 or its last 4 characters, the ends a masked echo keeps. Shorter keys are placeholders such
    /// as local servers accept, whose ends match ordinary words. A fragment of a longer key matches
    /// unrelated text only rarely, and then costs a quote rather than the key.
    pub(crate) fn appears_in(&self, text: &str) -> bool {
        if text.contains(&self.0) {
            return true;
        }
        let chars: Vec<char> = self.0.chars().collect();
        if chars.len() < 16 {
            return false;
        }
        let head: String = chars[..8].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        text.contains(&head) || text.contains(&tail)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({REDACTED})")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

#[cfg(test)]
#[path = "secret_tests.rs"]
mod tests;
