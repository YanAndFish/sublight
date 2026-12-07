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
