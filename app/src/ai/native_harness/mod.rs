//! Glue between the Agent request path and the in-process harness (`sublight_harness`).

pub(crate) mod auto_compact;
mod cli_agent_model;
pub(crate) mod context_usage;
pub(crate) mod context_window;
pub mod engine;
mod splitter;
mod transport;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use futures::StreamExt as _;
use futures::stream::BoxStream;
use instant::Instant;
use splitter::ClientSplitter;
use sublight_harness::{Clock, HarnessEnv, IdSource, endpoint};
use transport::HttpTransport;
use uuid::Uuid;
use warp_core::brand::PRODUCT_NAME;
use warp_core::channel::ChannelState;
use warp_core::offline::is_offline;
use warp_multi_agent_api as api;
use warpui::r#async::Timer;

/// Who answers a request built for the server.
pub enum Route {
    /// The harness, in process. The stream always ends with `StreamFinished`.
    Local(BoxStream<'static, api::ResponseEvent>),
    /// The server, sent the request unchanged.
    Server(Box<api::Request>),
}

/// Takes over every request while offline, so a request carrying endpoint keys never reaches the
/// server: the harness sends the selected endpoint's key to that endpoint only. Does no I/O; the
/// harness starts when its stream is polled.
pub fn route(mut request: api::Request) -> Route {
    if !is_offline() {
        return Route::Server(Box::new(request));
    }
    let env = harness_env();
    let events = match endpoint::take_selected(&mut request) {
        Ok(selected) => sublight_harness::run(request, selected, env).boxed(),
        Err(error) => sublight_harness::refuse(request, error, env).boxed(),
    };
    Route::Local(events)
}

fn harness_env() -> HarnessEnv {
    HarnessEnv {
        transport: Arc::new(HttpTransport::shared()),
        clock: Arc::new(SystemClock),
        ids: Arc::new(RandomIds),
        product_name: PRODUCT_NAME.to_owned(),
        user_agent: match ChannelState::app_version() {
            Some(version) => format!("{PRODUCT_NAME}/{version}"),
            None => PRODUCT_NAME.to_owned(),
        },
        settings_url: Some(settings_url()),
        splitter: Arc::new(ClientSplitter),
        auto_compact_tokens: context_window::auto_compact_tokens_setting(),
    }
}

/// The link to the settings page where the user picks the engine and manages model endpoints.
pub(crate) fn settings_url() -> String {
    format!("{}://settings/agent_models", ChannelState::url_scheme())
}

struct SystemClock;

#[async_trait]
impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }

    async fn sleep(&self, duration: Duration) {
        // async-io drives its timers from a thread of its own, so this fires whichever executor,
        // Tokio or not, polls the harness.
        Timer::after(duration).await;
    }
}

struct RandomIds;

impl IdSource for RandomIds {
    fn new_id(&self) -> String {
        Uuid::new_v4().to_string()
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
