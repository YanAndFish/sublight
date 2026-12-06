use std::fmt;

use crate::Secret;

/// Why the endpoint says it refused a request, cleaned up so a card can quote it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EndpointReason(String);

const MAX_CHARS: usize = 300;

impl EndpointReason {
    /// Flattens whitespace and control characters to single spaces and caps the length. `None`
    /// when nothing is left, or when `text` contains `key`.
    pub(crate) fn new(text: &str, key: Option<&Secret>) -> Option<Self> {
        if key.is_some_and(|key| key.appears_in(text)) {
            return None;
        }
        let flat = text
            .split(|c: char| c.is_whitespace() || c.is_control())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if flat.is_empty() {
            return None;
        }
        if flat.chars().count() <= MAX_CHARS {
            return Some(Self(flat));
        }
        let mut capped: String = flat.chars().take(MAX_CHARS - 1).collect();
        capped.truncate(capped.trim_end().len());
        capped.push('…');
        Some(Self(capped))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// Leaves the text out: an endpoint may repeat account details or request content in it, and
/// logs must not carry those.
impl fmt::Debug for EndpointReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EndpointReason(..)")
    }
}
