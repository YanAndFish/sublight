//! Tips for cloud mode loading screen.

use warp_core::brand;
use warpui::AppContext;
use warpui::keymap::Keystroke;

use crate::ai::agent_tips::AITip;

/// A cloud mode tip with text and optional link.
#[derive(Clone, Debug)]
pub struct CloudModeTip {
    text: String,
    link: Option<String>,
}

impl CloudModeTip {
    pub fn new(text: impl Into<String>, link: Option<impl Into<String>>) -> Self {
        Self {
            text: text.into(),
            link: link.map(|l| l.into()),
        }
    }
}

impl AITip for CloudModeTip {
    fn keystroke(&self, _app: &AppContext) -> Option<Keystroke> {
        None
    }

    fn link(&self) -> Option<String> {
        self.link.clone()
    }

    fn description(&self) -> &str {
        &self.text
    }

    // Uses the default implementation which adds "Tip: " prefix and parses backticks as inline code
}

/// Returns a collection of tips for the cloud mode loading screen.
pub fn get_cloud_mode_tips() -> Vec<CloudModeTip> {
    vec![
        CloudModeTip::new(
            "Install the cloud agents Slack integration to trigger agents from any channel or DM.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Build programmatic agents using the cloud agents TypeScript and Python SDKs.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Set team or personal secrets for agents using the `oz secret` command.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "View all your agent runs and their status in the cloud agents web app.",
            Some("https://oz.warp.dev"),
        ),
        CloudModeTip::new(
            "Join any cloud agent run in real-time using Agent Session Sharing.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Set up recurring agents that run on cron schedules for automated maintenance.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Create agents that automatically fix bugs when issues are filed in Linear.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Add the `warp-agent` label to a Jira issue to start an Oz cloud agent on it.",
            Some("https://docs.warp.dev/platform/integrations/jira"),
        ),
        CloudModeTip::new(
            "Build agents that respond to CI failures and attempt automatic fixes.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Run agents from GitHub Actions using the `oz-agent-action`.",
            Some("https://github.com/warpdotdev/oz-agent-action"),
        ),
        CloudModeTip::new(
            "Call the cloud agents REST API to trigger agents from any backend service or internal tool.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Create reusable environments with Docker images for consistent agent execution.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Share agent session links with your team for collaborative debugging.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Use the `--share` flag with the cloud agents CLI to enable session sharing from anywhere.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Fork a completed cloud agent session into the app to continue the work locally.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Build internal tools that use agents to answer questions from your databases.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Create a scheduled agent to clean up stale feature flags every week.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Tag the cloud agent in Linear issues to automatically investigate and propose fixes.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Run agents on remote dev boxes or CI runners using the cloud agents CLI.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Configure MCP servers to give cloud agents access to GitHub, Linear, and Sentry.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Use `oz agent run` to kick off tasks without opening the terminal.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "View your teammates' agent runs in the cloud agents web app for shared visibility.",
            Some("https://oz.warp.dev"),
        ),
        CloudModeTip::new(
            "Build agents that automatically triage and label incoming GitHub issues.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Set up an agent to generate daily summaries of newly opened issues.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Create an agent that automatically reviews PRs and suggests improvements.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Use `oz environment create` to define reproducible execution contexts.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Trigger agents from webhooks to respond to production incidents.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Build an agent that restarts services or scales deployments when alerts fire.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Use personal secrets for credentials that should only be used by your agents.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Use team secrets for shared infrastructure credentials across all agents.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Create an agent that runs nightly to check for dependency updates.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Build an agent that automatically formats and lints code on a schedule.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Use `oz schedule create` to set up cron-triggered agents.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Pause and resume scheduled agents without deleting them using `oz schedule pause`.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Use `oz mcp list` to see which MCP servers are available to your agents.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Build an internal Slack bot that delegates coding tasks to cloud agents.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Create an agent that responds to @mentions in Slack threads with full context.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Use the cloud agents TypeScript SDK to build custom automation pipelines.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Use the cloud agents Python SDK to integrate agents into your data pipelines.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Monitor agent success rates and runtimes using the cloud agents API.",
            Some(brand::DOCS_URL),
        ),
        CloudModeTip::new(
            "Build a dashboard that tracks all agent activity across your team.",
            Some(brand::DOCS_URL),
        ),
    ]
}
