use warp_core::channel::ChannelState;

pub const USER_DOCS_URL: &str = warp_core::brand::DOCS_URL;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const GITHUB_ISSUES_URL: &str = warp_core::brand::ISSUES_URL;
/// Upstream links to its Slack community here; the fork has none, so this
/// points at the repository instead.
pub const SLACK_URL: &str = warp_core::brand::REPOSITORY_URL;
pub const PRIVACY_POLICY_URL: &str = "https://www.warp.dev/privacy";

pub fn feedback_form_url() -> String {
    let mut url = url::Url::parse(&format!("{}/new/choose", warp_core::brand::ISSUES_URL))
        .expect("Should not fail to parse");
    if let Some(version) = ChannelState::app_version() {
        url.query_pairs_mut().append_pair("warp-version", version);
    }
    url.query_pairs_mut()
        .append_pair("os-version", &os_info::get().version().to_string());
    url.to_string()
}
