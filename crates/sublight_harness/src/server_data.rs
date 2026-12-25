//! What the harness records on a stored message, in its opaque `server_message_data`. The client
//! never reads it and round-trips it unchanged.

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct ServerData {
    /// On a reasoning message: the delta field the reasoning arrived in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reasoning_field: Option<String>,
    /// On the last message a main-agent model call stored, or on its first tool call when it stored
    /// no text: how large that call's input was. On a summary the harness wrote: how large the input
    /// that the summary shortened to is estimated to be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) usage: Option<InputUsage>,
    /// On a summary the harness wrote: the id of the last message of the root task that its
    /// compaction call's input held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) covers_through: Option<String>,
    /// On a tool call message: the call as the model sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model_call: Option<ModelCall>,
    /// On a read the harness sent itself to wait for a command, in place of a model call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) wait: Option<Wait>,
    /// On the root's Subagent call that opened a subtask for a running command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cli: Option<Cli>,
    /// On the text that ends the subagent's answer to a question about a command. An answer that
    /// broke off has no such mark.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) answered: bool,
}

/// A tool call as the model sent it, except that empty arguments become `{}`, and an empty id, or
/// one another call of the conversation already has, a fresh one. Repeated byte for byte in every
/// later model input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ModelCall {
    pub(crate) id: String,
    pub(crate) name: String,
    /// The raw argument string.
    pub(crate) arguments: String,
}

/// The size of a model input, in tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InputUsage {
    /// As the endpoint reported it, or as estimated when it reported none.
    pub(crate) tokens: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) estimated: bool,
    /// The harness's own estimate of the same input, from which later inputs are projected.
    pub(crate) estimate: u64,
}

/// One read of a wait: what the next request needs to go on waiting or stop. Times are wall-clock
/// milliseconds since the Unix epoch, as the harness keeps nothing between requests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Wait {
    /// The protocol `tool_call_id` of the `run_shell_command` call the wait is for.
    pub(crate) for_call: String,
    /// When the wait ends.
    pub(crate) deadline_ms: u64,
    /// When this read was sent.
    pub(crate) sent_ms: u64,
    /// The longest this read asked the client to wait, in seconds.
    pub(crate) hop_seconds: u64,
    /// Whether the read was sent because the subagent stopped, answering without a call: one that
    /// comes back still running is followed by the next, without the subagent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) subagent_stopped: bool,
}

/// Why and since when a subtask watches a command. Times as in [`Wait`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Cli {
    /// The protocol `tool_call_id` of the `run_shell_command` call the subtask was opened for. For
    /// a question, that of the call that ran the command, which the client names when the model
    /// ran it.
    pub(crate) for_call: String,
    pub(crate) mode: CliMode,
    /// The command line that runs.
    pub(crate) command: String,
    /// What the model asked to get done in the command, for a command it runs to interact with.
    #[serde(default)]
    pub(crate) task: String,
    /// How long the model said the command would take, when it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expected_seconds: Option<u64>,
    /// When the command started: two seconds before its first snapshot arrived. For a question,
    /// when the question arrived: how long the command had run before is unknown.
    pub(crate) started_ms: u64,
    /// When the harness stops waiting for the command to end; when the subtask opened, for a
    /// command it does not wait for.
    pub(crate) deadline_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CliMode {
    /// The harness waits for the command to end.
    Wait,
    /// The model ran the command to get its `task` done inside it: the subagent takes the command
    /// over at once.
    Interact,
    /// The user asked about the command while it ran: the subagent answers at once.
    Query,
}

impl ServerData {
    /// Reads `data`; data the harness did not write reads as empty.
    pub(crate) fn read(data: &str) -> Self {
        serde_json::from_str(data).unwrap_or_default()
    }

    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).expect("the record holds only strings and integers")
    }
}

/// `time` as stored in a [`Wait`]; a time before the epoch stores as the epoch.
pub(crate) fn to_millis(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}
