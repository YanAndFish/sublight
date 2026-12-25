//! The MCP servers the user configured in the app, handed to the local agent when it opens a
//! session.
//!
//! They are the servers the app runs from MCP config files in scope of the session's directory;
//! servers installed on the MCP page are Drive objects, which need an account. Each goes with its
//! own command, environment, URL and headers, to the agent process only. A server the app signed
//! in to through OAuth and one served from a Warp host are left out: the agent cannot sign in to
//! the first, and the second needs an account. Which transports the agent takes is what it
//! announces at `initialize`; a URL server goes as the transport the app found it speaks when it
//! connected.

use std::collections::HashMap;
use std::path::Path;

use cloud_object_models::{JSONMCPServer, JSONTransportType};
use mcp::ConnectedTransport;
use serde::Deserialize;
use serde_json::Value;
use url::Url;
use warpui::{AppContext, SingletonEntity as _};

use super::super::mcp_server_for_acp;
use super::super::protocol::McpServer;
use crate::ai::agent_sdk::driver::harness::ResolvedMCPServers;
use crate::ai::mcp::parsing::resolve_json;
use crate::ai::mcp::templatable_installation::TemplatableMCPServerInstallation;
use crate::ai::mcp::{FileBasedMCPManager, TemplatableMCPServerManager};

/// The hosts whose servers need the account the app does not have.
const WARP_DOMAIN: &str = "warp.dev";

/// The MCP transports an agent takes besides stdio, which every ACP agent takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(super) struct McpCapabilities {
    pub http: bool,
    pub sse: bool,
}

impl McpCapabilities {
    /// Reads the `mcpCapabilities` an agent announced at `initialize`.
    pub fn announced(capabilities: Option<&Value>) -> Self {
        capabilities
            .and_then(|capabilities| serde_json::from_value(capabilities.clone()).ok())
            .unwrap_or_default()
    }
}

/// A server the app runs, with what decides whether it may be handed over.
pub(super) struct RunningServer<'a> {
    pub installation: &'a TemplatableMCPServerInstallation,
    /// Whether the app signed in to it through OAuth, whose tokens stay with the app.
    pub signed_in: bool,
    pub transport: ConnectedTransport,
}

/// The servers the app runs for `cwd` that may be handed to the local agent.
pub(in crate::ai) fn configured_mcp_servers(cwd: &Path, ctx: &AppContext) -> ResolvedMCPServers {
    let file_based = FileBasedMCPManager::as_ref(ctx);
    let running = TemplatableMCPServerManager::as_ref(ctx)
        .get_active_file_based_servers(cwd, ctx)
        .into_iter()
        .filter_map(|(uuid, info)| {
            Some(RunningServer {
                installation: file_based.get_installation_by_uuid(uuid)?,
                signed_in: info.is_authenticated_transport(),
                transport: info.transport(),
            })
        });
    resolve_servers(running)
}

/// Renders each server's config with its own values, leaving out those the app signed in to and
/// those whose config does not render.
pub(super) fn resolve_servers<'a>(
    running: impl IntoIterator<Item = RunningServer<'a>>,
) -> ResolvedMCPServers {
    let mut resolved = ResolvedMCPServers::default();
    for server in running {
        let installation = server.installation;
        let name = &installation.templatable_mcp_server().name;
        if server.signed_in {
            log::info!(
                "Not handing the MCP server {name:?} to the local agent: the app signed in to it, \
                 and the sign-in stays with the app"
            );
            continue;
        }
        let rendered = resolve_json(installation);
        let Ok(configs) = serde_json::from_str::<HashMap<String, JSONMCPServer>>(&rendered) else {
            log::warn!(
                "Not handing the MCP server {name:?} to the local agent: its config does not render"
            );
            continue;
        };
        for (name, config) in configs {
            resolved
                .installation_ids
                .insert(name.clone(), installation.uuid());
            resolved.transports.insert(name.clone(), server.transport);
            resolved.configs.insert(name, config);
        }
    }
    resolved
}

/// The servers of `configured` an agent that takes `capabilities` is handed.
pub(super) fn servers_for_agent(
    configured: &ResolvedMCPServers,
    capabilities: McpCapabilities,
) -> Vec<McpServer> {
    let mut names: Vec<&String> = configured.configs.keys().collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|name| {
            let config = &configured.configs[name];
            let transport = AcpTransport::of(config, configured.transports.get(name).copied());
            let host_refusal = match &config.transport_type {
                JSONTransportType::CLIServer { .. } => None,
                JSONTransportType::SSEServer { url, .. } => match host(url) {
                    // Its host cannot be told apart from a Warp host.
                    None => Some("its URL names no host"),
                    Some(host) if is_warp_host(&host) => Some("its host needs an account"),
                    Some(_) => None,
                },
            };
            let refusal = host_refusal.or(match transport {
                AcpTransport::Stdio => None,
                AcpTransport::Http if capabilities.http => None,
                AcpTransport::Http => Some("the agent does not take HTTP servers"),
                AcpTransport::Sse if capabilities.sse => None,
                AcpTransport::Sse => Some("the agent does not take SSE servers"),
            });
            if let Some(refusal) = refusal {
                log::info!("Not handing the MCP server {name:?} to the local agent: {refusal}");
                return None;
            }
            let mut server = mcp_server_for_acp(name, config);
            if let (McpServer::Remote { kind, .. }, AcpTransport::Sse) = (&mut server, transport) {
                *kind = "sse";
            }
            Some(server)
        })
        .collect()
}

/// The ACP transport a server is handed over.
#[derive(Clone, Copy)]
enum AcpTransport {
    Stdio,
    Http,
    Sse,
}

impl AcpTransport {
    /// A URL server's config does not tell Streamable HTTP from legacy SSE; `connected`, what the
    /// app found when it connected, does.
    fn of(config: &JSONMCPServer, connected: Option<ConnectedTransport>) -> Self {
        match (&config.transport_type, connected) {
            (JSONTransportType::CLIServer { .. }, _) => Self::Stdio,
            (JSONTransportType::SSEServer { .. }, Some(ConnectedTransport::LegacySse)) => Self::Sse,
            (
                JSONTransportType::SSEServer { .. },
                Some(ConnectedTransport::StreamableHttp | ConnectedTransport::Stdio) | None,
            ) => Self::Http,
        }
    }
}

/// The host `url` names, as DNS compares names: in lowercase, and without the trailing dot of a
/// fully qualified name.
fn host(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    Some(url.host_str()?.trim_end_matches('.').to_ascii_lowercase())
}

fn is_warp_host(host: &str) -> bool {
    host == WARP_DOMAIN || host.ends_with(&format!(".{WARP_DOMAIN}"))
}

#[cfg(test)]
#[path = "local_mcp_tests.rs"]
mod tests;
