use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::ai::mcp::parsing::ParsedTemplatableMCPServerResult;

/// The installation the app makes of a config file whose `mcpServers` is `json`, a
/// `{name: config}` object.
fn installation(json: &Value) -> TemplatableMCPServerInstallation {
    let file = json!({ "mcpServers": json });
    ParsedTemplatableMCPServerResult::from_config_file_json(&file.to_string())
        .unwrap()
        .remove(0)
        .templatable_mcp_server_installation
        .expect("the config makes an installation")
}

fn running_over(
    installation: &TemplatableMCPServerInstallation,
    transport: ConnectedTransport,
) -> RunningServer<'_> {
    RunningServer {
        installation,
        signed_in: false,
        transport,
    }
}

fn running(installation: &TemplatableMCPServerInstallation) -> RunningServer<'_> {
    running_over(installation, ConnectedTransport::StreamableHttp)
}

fn configured(servers: Value) -> ResolvedMCPServers {
    let installations: Vec<_> = servers
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, config)| installation(&json!({ name: config })))
        .collect();
    resolve_servers(installations.iter().map(running))
}

fn handed(configured: &ResolvedMCPServers, capabilities: McpCapabilities) -> Value {
    serde_json::to_value(servers_for_agent(configured, capabilities)).unwrap()
}

const HTTP: McpCapabilities = McpCapabilities {
    http: true,
    sse: false,
};

const SSE: McpCapabilities = McpCapabilities {
    http: false,
    sse: true,
};

#[test]
fn a_command_server_is_handed_over_with_its_own_environment() {
    let configured = configured(json!({
        "files": {"command": "npx", "args": ["-y", "files-server"], "env": {"API_KEY": "secret"}}
    }));

    assert_eq!(
        handed(&configured, McpCapabilities::default()),
        json!([{"name": "files", "command": "npx", "args": ["-y", "files-server"],
                "env": [{"name": "API_KEY", "value": "secret"}]}])
    );
}

#[test]
fn a_url_server_is_handed_over_with_its_headers_only_to_an_agent_that_takes_http() {
    let configured = configured(json!({
        "search": {"url": "https://mcp.example.com/mcp", "headers": {"Authorization": "Bearer t"}}
    }));

    assert_eq!(
        handed(&configured, HTTP),
        json!([{"type": "http", "name": "search", "url": "https://mcp.example.com/mcp",
                "headers": [{"name": "Authorization", "value": "Bearer t"}]}])
    );
    assert_eq!(handed(&configured, SSE), json!([]));
}

#[test]
fn a_url_server_that_speaks_legacy_sse_is_handed_over_as_sse_only_to_an_agent_that_takes_sse() {
    let legacy = installation(&json!({
        "legacy": {"url": "https://mcp.example.com/sse", "headers": {"Authorization": "Bearer t"}}
    }));
    let configured = resolve_servers([running_over(&legacy, ConnectedTransport::LegacySse)]);
    let as_sse = json!([{"type": "sse", "name": "legacy", "url": "https://mcp.example.com/sse",
                         "headers": [{"name": "Authorization", "value": "Bearer t"}]}]);

    assert_eq!(handed(&configured, SSE), as_sse);
    assert_eq!(
        handed(
            &configured,
            McpCapabilities {
                http: true,
                sse: true
            }
        ),
        as_sse
    );
    assert_eq!(handed(&configured, HTTP), json!([]));
}

fn handed_names(configured: &ResolvedMCPServers) -> Vec<Value> {
    servers_for_agent(configured, HTTP)
        .iter()
        .map(|server| serde_json::to_value(server).unwrap()["name"].clone())
        .collect()
}

#[test]
fn a_server_on_a_warp_host_is_not_handed_over() {
    let configured = configured(json!({
        "hosted": {"url": "https://app.warp.dev/mcp"},
        "apex": {"url": "https://WARP.dev/mcp"},
        "uppercase": {"url": "https://APP.Warp.DEV/mcp"},
        "fqdn": {"url": "https://app.warp.dev./mcp"},
        "apex_fqdn": {"url": "https://warp.dev./mcp"},
        "with_user": {"url": "https://someone@app.warp.dev/mcp"},
        "lookalike": {"url": "https://notwarp.dev/mcp"},
        "warp_as_user": {"url": "https://warp.dev@mcp.example.com/mcp"}
    }));

    assert_eq!(
        handed_names(&configured),
        [json!("lookalike"), json!("warp_as_user")]
    );
}

#[test]
fn a_server_whose_url_names_no_host_is_not_handed_over() {
    let configured = configured(json!({
        "relative": {"url": "app.warp.dev/mcp"},
        "not_a_url": {"url": "not a url"},
        "plain": {"url": "https://mcp.example.com/mcp"}
    }));

    assert_eq!(handed_names(&configured), [json!("plain")]);
}

#[test]
fn a_server_the_app_signed_in_to_is_not_handed_over() {
    let signed_in = installation(&json!({"oauth": {"url": "https://mcp.example.com/mcp"}}));
    let plain = installation(&json!({"plain": {"command": "plain-server"}}));

    let configured = resolve_servers([
        RunningServer {
            installation: &signed_in,
            signed_in: true,
            transport: ConnectedTransport::StreamableHttp,
        },
        running(&plain),
    ]);

    assert_eq!(configured.configs.keys().collect::<Vec<_>>(), ["plain"]);
    assert_eq!(configured.installation_ids["plain"], plain.uuid());
}

#[test]
fn the_capabilities_are_read_from_what_the_agent_announced() {
    assert_eq!(
        McpCapabilities::announced(Some(&json!({"http": true, "sse": false}))),
        HTTP
    );
    assert_eq!(McpCapabilities::announced(None), McpCapabilities::default());
    assert_eq!(
        McpCapabilities::announced(Some(&json!("unexpected"))),
        McpCapabilities::default()
    );
}

#[test]
fn a_server_whose_config_does_not_render_is_left_out_and_the_others_kept() {
    let plain = installation(&json!({"plain": {"command": "plain-server"}}));
    let mut broken_server = plain.templatable_mcp_server().clone();
    broken_server.name = "broken".to_owned();
    broken_server.template.json = "{\"broken\": ".to_owned();
    let broken =
        TemplatableMCPServerInstallation::new(Uuid::new_v4(), broken_server, HashMap::new());

    let configured = resolve_servers([running(&broken), running(&plain)]);

    assert_eq!(configured.configs.keys().collect::<Vec<_>>(), ["plain"]);
}
