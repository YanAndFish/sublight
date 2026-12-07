//! Offline defaults of secret redaction. Offline, the output of commands run in the agent view goes
//! with the next prompt to the user's model endpoint, and nothing else turns redaction on: upstream
//! adds the recommended patterns only after the first sync with the server.

use regex::Regex;
use warp_core::offline::is_offline;

use super::CustomSecretRegex;
use crate::terminal::model::secrets::regexes::{
    DEFAULT_REGEXES_WITH_NAMES, FIREBASE_AUTH_DOMAIN, IPV4_ADDRESS, IPV6_ADDRESS, MAC_ADDRESS,
    PHONE_NUMBER,
};

/// Recommended patterns that match no credential. Masking them would hide every address in terminal
/// output from the user and the model.
const NOT_CREDENTIALS: [&str; 5] = [
    IPV4_ADDRESS,
    IPV6_ADDRESS,
    PHONE_NUMBER,
    MAC_ADDRESS,
    FIREBASE_AUTH_DOMAIN,
];

/// The secret patterns in use until the user edits the list: offline, the recommended patterns that
/// match keys and tokens; online, none.
pub(crate) fn default_custom_secret_regex_list() -> Vec<CustomSecretRegex> {
    if !is_offline() {
        return Vec::new();
    }
    DEFAULT_REGEXES_WITH_NAMES
        .iter()
        .filter(|default_regex| !NOT_CREDENTIALS.contains(&default_regex.pattern))
        .filter_map(|default_regex| {
            Some(CustomSecretRegex {
                pattern: Regex::new(default_regex.pattern).ok()?,
                name: Some(default_regex.name.to_owned()),
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "offline_secret_redaction_tests.rs"]
mod tests;
