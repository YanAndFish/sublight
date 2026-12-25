use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use instant::Instant;

use crate::Transport;

/// What the harness needs from its host.
pub struct HarnessEnv {
    pub transport: Arc<dyn Transport>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdSource>,
    /// Shown to the model in the system prompt; an empty name leaves out the sections that use it.
    pub product_name: String,
    pub user_agent: String,
    /// Opened by the "Open settings" action on error cards; without it the cards offer no such
    /// action.
    pub settings_url: Option<String>,
    pub splitter: Arc<dyn CommandSplitter>,
    /// The input size in tokens at which the user asked for conversations to be compacted, which
    /// applies when lower than 90% of the model's context window.
    pub auto_compact_tokens: Option<u32>,
}

/// How the client splits a command line into the commands it checks before running it.
pub trait CommandSplitter: Send + Sync {
    /// Whether the client finds any command in `command`. The client runs a line in which it finds
    /// none without asking the user, whatever the permissions say.
    fn finds_command(&self, command: &str) -> bool;
}

#[async_trait]
pub trait Clock: Send + Sync {
    /// The wall-clock time, for timestamps and dates.
    fn now(&self) -> SystemTime;

    /// A reading that never goes back, for measuring how long something took.
    fn instant(&self) -> Instant;

    async fn sleep(&self, duration: Duration);
}

pub trait IdSource: Send + Sync {
    /// Returns an id that no earlier call returned.
    fn new_id(&self) -> String;
}
