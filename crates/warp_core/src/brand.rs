//! Sublight product identity.
//!
//! Every user-visible product name, identifier and link lives here so that a
//! rename only has to touch this file (plus the static assets listed in
//! `docs/fork/branding.md`). Internal identifiers such as crate names, module
//! names, type names and `WARP_*` environment variables intentionally keep
//! their upstream names to keep merges with upstream cheap.
//!
//! The `*!()` macros expand to string literals so they can be used inside
//! `concat!` (for `&'static str` constants) and as the format string of
//! `format!`-style macros. Prefer the constants everywhere else.

use crate::AppId;

/// Expands to the product display name as a string literal.
#[macro_export]
macro_rules! product_name {
    () => {
        "Sublight"
    };
}

/// Expands to the lowercase product identifier as a string literal. Used for
/// the executable name, the URL scheme and file names.
#[macro_export]
macro_rules! product_id {
    () => {
        "sublight"
    };
}

/// Expands to the reverse-DNS bundle identifier as a string literal.
#[macro_export]
macro_rules! bundle_id {
    () => {
        "io.github.yanandfish.Sublight"
    };
}

/// The product display name, e.g. in window titles, menus and the About page.
pub const PRODUCT_NAME: &str = product_name!();

/// The lowercase product identifier.
pub const PRODUCT_ID: &str = product_id!();

/// The reverse-DNS bundle identifier (macOS `CFBundleIdentifier`, Linux app ID).
pub const BUNDLE_ID: &str = bundle_id!();

/// Components of [`BUNDLE_ID`], in the shape [`AppId`] expects.
///
/// The qualifier contains a dot because the reverse domain (`io.github`) has
/// two labels; [`AppId`]'s `Display` joins the parts with dots, which yields
/// [`BUNDLE_ID`] again.
pub const APP_ID_QUALIFIER: &str = "io.github";
pub const APP_ID_ORGANIZATION: &str = "yanandfish";
pub const APP_ID_APPLICATION_NAME: &str = product_name!();

/// Application name used for the terminal UI front-end's app ID.
pub const TUI_APP_ID_APPLICATION_NAME: &str = concat!(product_name!(), "Tui");

/// The URL scheme registered for deep links (`sublight://...`).
pub const URL_SCHEME: &str = product_id!();

/// Name of the per-user config directory in the home directory.
pub const CONFIG_DIR_NAME: &str = concat!(".", product_id!());

/// Name of the log file.
pub const LOG_FILE_NAME: &str = concat!(product_id!(), ".log");

/// Name of the app's command line entry point.
pub const CLI_COMMAND_NAME: &str = product_id!();

/// Name of the local-control command line tool.
pub const CTL_COMMAND_NAME: &str = concat!(product_id!(), "ctl");

/// Value exported as `TERM_PROGRAM` in sessions started by the app.
pub const TERM_PROGRAM: &str = product_name!();

/// Directory name used for XDG/AppData project directories on Linux.
pub const LINUX_APP_DIR_NAME: &str = product_name!();

/// Where users get the source code (AGPL-3.0 section 13).
pub const REPOSITORY_URL: &str = "https://github.com/YanAndFish/sublight";

/// Where users report problems.
pub const ISSUES_URL: &str = "https://github.com/YanAndFish/sublight/issues";

/// Where users download releases.
pub const RELEASES_URL: &str = "https://github.com/YanAndFish/sublight/releases";

/// GitHub's record of the latest release, without drafts and prereleases.
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/YanAndFish/sublight/releases/latest";

/// The license text, for builds that do not bundle it.
pub const LICENSE_URL: &str = "https://github.com/YanAndFish/sublight/blob/main/LICENSE-AGPL";

/// The notice that says how the third-party license list is generated, for builds that do not
/// bundle that list.
pub const NOTICE_URL: &str = "https://github.com/YanAndFish/sublight/blob/main/NOTICE";

/// Fork documentation. Used in place of upstream's hosted documentation.
pub const DOCS_URL: &str = "https://github.com/YanAndFish/sublight/tree/main/docs/fork";

/// The upstream project this fork is based on.
pub const UPSTREAM_REPOSITORY_URL: &str = "https://github.com/warpdotdev/warp";

/// Copyright notice shown in the About page and the macOS bundle.
///
/// Upstream's notice must be kept (AGPL-3.0 section 5); the fork's line is
/// appended after it.
pub const COPYRIGHT_NOTICE: &str =
    "Copyright (C) 2020-2026 Denver Technologies, Inc.\nCopyright (C) 2026 Sublight contributors";

/// Disclaimer required by compliance rule C7 (docs/fork/compliance.md).
pub const NON_AFFILIATION_NOTICE: &str = concat!(
    product_name!(),
    " is a modified version of the open-source Warp client. It is not affiliated with, \
     endorsed by, or sponsored by Warp (Denver Technologies, Inc.) or OpenCode."
);

/// The app ID used by the GUI app.
pub fn app_id() -> AppId {
    AppId::new(
        APP_ID_QUALIFIER,
        APP_ID_ORGANIZATION,
        APP_ID_APPLICATION_NAME,
    )
}

/// The app ID used by the terminal UI front-end.
pub fn tui_app_id() -> AppId {
    AppId::new(
        APP_ID_QUALIFIER,
        APP_ID_ORGANIZATION,
        TUI_APP_ID_APPLICATION_NAME,
    )
}

#[cfg(test)]
#[path = "brand_tests.rs"]
mod tests;
