//! The question put to GitHub about the latest release, and the reading of its answer.

use std::sync::LazyLock;
use std::time::Duration;

use ai::api_keys::is_local_url;
use anyhow::{Context as _, Result, ensure};
use async_compat::Compat;
use channel_versions::ParsedVersion;
use regex::Regex;
use reqwest::{StatusCode, redirect, retry};
use serde::Deserialize;
use url::Url;
use warp_core::brand;
use warp_core::offline::update_check_url;

const TIMEOUT: Duration = Duration::from_secs(10);

/// Names a server to ask instead of GitHub. Read in debug builds only.
const URL_OVERRIDE_VAR: &str = "SUBLIGHT_UPDATE_CHECK_URL";

/// The tags the release script makes, such as `v0.2026.12.25.17.04.sublight_00`.
static RELEASE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^v0\.[0-9]{4}(\.[0-9]{2}){4}\.",
        warp_core::product_id!(),
        r"_[0-9]{2}$"
    ))
    .expect("the release tag pattern is valid")
});

#[derive(Clone)]
pub(super) struct Endpoint {
    pub url: String,
    pub timeout: Duration,
}

impl Endpoint {
    /// Where this build may ask, or `None` when it may not.
    pub fn allowed() -> Option<Self> {
        let url = update_check_url()?;
        let url_override = if cfg!(debug_assertions) {
            std::env::var(URL_OVERRIDE_VAR).ok()
        } else {
            None
        };
        Some(Self {
            url: url_override.unwrap_or_else(|| url.to_owned()),
            timeout: TIMEOUT,
        })
    }
}

/// The version of a release, checked to be nothing but a tag of this product, so it is safe to show
/// and to build an address from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReleaseVersion(String);

impl ReleaseVersion {
    pub(super) fn from_tag(tag: &str) -> Option<Self> {
        (RELEASE_TAG.is_match(tag) && ParsedVersion::try_from(tag).is_ok())
            .then(|| Self(tag.to_owned()))
    }

    /// Whether this release came after `installed`. A version that does not parse is not older.
    pub(super) fn is_newer_than(&self, installed: &str) -> bool {
        match (
            ParsedVersion::try_from(self.0.as_str()),
            ParsedVersion::try_from(installed),
        ) {
            (Ok(release), Ok(installed)) => release > installed,
            (Err(_), _) | (_, Err(_)) => false,
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// The page where the user downloads this release.
    pub(crate) fn page_url(&self) -> String {
        format!("{}/tag/{}", brand::RELEASES_URL, self.0)
    }
}

/// All that is read of GitHub's answer. The addresses in it are left out on purpose: the app opens
/// only [`ReleaseVersion::page_url`].
#[derive(Deserialize)]
struct LatestRelease {
    tag_name: String,
}

/// Asks `endpoint` for the latest release. `None` means there is none, or none with a tag of this
/// product.
pub(super) async fn latest(
    endpoint: Endpoint,
    installed: Option<&str>,
) -> Result<Option<ReleaseVersion>> {
    let user_agent = match installed {
        Some(version) => format!("{}/{version}", brand::PRODUCT_NAME),
        None => brand::PRODUCT_NAME.to_owned(),
    };
    // reqwest needs a Tokio reactor, which the executor polling this may not provide.
    Compat::new(ask(endpoint, user_agent)).await
}

/// The client is built here and dropped with the answer. It is neither the app's shared one, which
/// adds headers for the server upstream runs, nor one that keeps anything between two checks.
async fn ask(endpoint: Endpoint, user_agent: String) -> Result<Option<ReleaseVersion>> {
    let url = Url::parse(&endpoint.url).context("the address is not a URL")?;
    let client = reqwest::Client::builder()
        .user_agent(user_agent)
        .timeout(endpoint.timeout)
        // A redirect names another address to ask, and the answer does not get to choose one.
        .redirect(redirect::Policy::none())
        .retry(retry::never())
        // Each of these would add its name to the request.
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd();
    // Through the system's proxy even a loopback request would leave this computer.
    let client = if is_local_url(&url) {
        client.no_proxy()
    } else {
        client
    }
    .build()?;

    let response = client.get(url).send().await?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    ensure!(status.is_success(), "the answer has status {status}");
    let release: LatestRelease = response.json().await?;
    Ok(ReleaseVersion::from_tag(&release.tag_name))
}

#[cfg(test)]
#[path = "release_tests.rs"]
mod tests;
