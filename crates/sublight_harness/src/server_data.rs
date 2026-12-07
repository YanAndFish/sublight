//! What the harness records on a stored message, in its opaque `server_message_data`. The client
//! never reads it and round-trips it unchanged.

use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct ServerData {
    /// On a reasoning message: the delta field the reasoning arrived in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reasoning_field: Option<String>,
    /// On a tool call message: the call as the model sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model_call: Option<ModelCall>,
}

/// A tool call as the model sent it, empty arguments as `{}`, repeated byte for byte in every later
/// model input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ModelCall {
    pub(crate) id: String,
    pub(crate) name: String,
    /// The raw argument string.
    pub(crate) arguments: String,
}

impl ServerData {
    /// Reads `data`; data the harness did not write reads as empty.
    pub(crate) fn read(data: &str) -> Self {
        serde_json::from_str(data).unwrap_or_default()
    }

    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).expect("the record holds only strings")
    }
}
