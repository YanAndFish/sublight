use futures::executor::block_on;

use super::*;
use crate::sublight_update::test_util::{FakeGitHub, release_json};

const TAG: &str = "v0.2026.12.25.17.04.sublight_00";

fn version(tag: &str) -> ReleaseVersion {
    ReleaseVersion::from_tag(tag).unwrap_or_else(|| panic!("{tag} should be a release tag"))
}

/// The answer to a check against `github`.
fn ask_for_latest(github: &FakeGitHub) -> Result<Option<ReleaseVersion>> {
    block_on(latest(github.endpoint(), Some(TAG)))
}

/// The user's privacy rests on this list, so it is the whole request, not a sample of it.
#[test]
fn the_request_carries_only_the_version() {
    for (installed, user_agent) in [
        (Some(TAG), "Sublight/v0.2026.12.25.17.04.sublight_00"),
        (None, "Sublight"),
    ] {
        let github = FakeGitHub::start();
        github.answer_with_release(TAG);
        block_on(latest(github.endpoint(), installed)).unwrap();

        let mut requests = github.requests();
        assert_eq!(requests.len(), 1);
        let mut head = requests.remove(0);
        head[1..].sort();
        let host = github
            .url()
            .replace("http://", "")
            .replace("/releases/latest", "");
        assert_eq!(
            head,
            [
                "GET /releases/latest HTTP/1.1".to_owned(),
                "accept: */*".to_owned(),
                format!("host: {host}"),
                format!("user-agent: {user_agent}"),
            ]
        );
    }
}

#[test]
fn a_release_is_read_from_the_answer() {
    let github = FakeGitHub::start();
    github.answer_with_release(TAG);
    assert_eq!(ask_for_latest(&github).unwrap(), Some(version(TAG)));
}

/// Every address in the answer names another host. The page to open is still this repository's.
#[test]
fn the_page_to_open_does_not_come_from_the_answer() {
    let github = FakeGitHub::start();
    github.answer_with_release(TAG);
    assert_eq!(
        ask_for_latest(&github).unwrap().unwrap().page_url(),
        "https://github.com/YanAndFish/sublight/releases/tag/v0.2026.12.25.17.04.sublight_00"
    );
}

#[test]
fn a_repository_without_releases_has_no_latest_one() {
    let github = FakeGitHub::start();
    github.answer(404, r#"{"message":"Not Found"}"#);
    assert_eq!(ask_for_latest(&github).unwrap(), None);
}

#[test]
fn a_tag_that_is_not_a_release_of_this_product_is_no_release() {
    for tag in [
        "",
        "latest",
        "v1.2.3",
        "v0.2026.12.25.17.04.stable_00",
        "0.2026.12.25.17.04.sublight_00",
        "v0.2026.12.25.17.04.sublight_",
        "v0.2026.12.25.17.04.sublight_00\n",
        "v0.2026.12.25.17.04.sublight_00/../../../../evil/app",
        "https://elsewhere.example.invalid/v0.2026.12.25.17.04.sublight_00",
        "v0.2026.12.25.17.04.sublight_00?x=y",
        // The right shape, but no such date.
        "v0.2026.13.45.17.04.sublight_00",
        // Another major version, and other numbers of digits.
        "v7.2026.12.25.17.04.sublight_00",
        "v00.2026.12.25.17.04.sublight_00",
        "v0.26.12.25.17.04.sublight_00",
        "v0.02026.12.25.17.04.sublight_00",
        "v0.2026.1.2.3.4.sublight_00",
        "v0.2026.012.25.17.04.sublight_00",
        "v0.2026.12.25.17.sublight_00",
        "v0.2026.12.25.17.04.05.sublight_00",
        "v0.2026.12.25.17.04.sublight_0",
        "v0.2026.12.25.17.04.sublight_000",
        "v0.2026.12.25.17.04.sublight_\u{0660}\u{0660}",
        &format!("v0.2026.12.25.17.04.sublight_{}", "0".repeat(200_000)),
    ] {
        assert_eq!(
            ReleaseVersion::from_tag(tag),
            None,
            "{:?}",
            tag.chars().take(60).collect::<String>()
        );
    }

    let github = FakeGitHub::start();
    github.answer_with_release("nightly");
    assert_eq!(ask_for_latest(&github).unwrap(), None);
}

/// The release script counts the builds of one commit from 00 to 99.
#[test]
fn every_tag_the_release_script_makes_is_a_release() {
    for tag in [
        "v0.2026.12.25.17.04.sublight_00",
        "v0.2026.12.25.17.04.sublight_99",
        "v0.2027.01.01.00.00.sublight_01",
    ] {
        assert_eq!(version(tag).as_str(), tag);
    }
}

#[test]
fn an_answer_that_names_no_release_is_an_error() {
    for (status, body) in [
        // GitHub's answers to a client over its rate limit.
        (403, r#"{"message":"API rate limit exceeded"}"#.to_owned()),
        (429, String::new()),
        (500, release_json(TAG)),
        (200, "<html>Sign in to this network</html>".to_owned()),
        (200, r#"{"message":"no tag here"}"#.to_owned()),
    ] {
        let github = FakeGitHub::start();
        github.answer(status, body.clone());
        assert!(ask_for_latest(&github).is_err(), "{status} {body}");
    }
}

#[test]
fn a_server_that_does_not_answer_is_an_error_when_the_time_is_up() {
    let github = FakeGitHub::start();
    let endpoint = Endpoint {
        timeout: Duration::from_millis(200),
        ..github.endpoint()
    };
    let error = block_on(latest(endpoint, Some(TAG))).unwrap_err();
    assert!(
        error
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_timeout),
        "{error:#}"
    );
    assert_eq!(github.requests().len(), 1, "the check is not repeated");
}

#[test]
fn an_unreachable_server_is_an_error() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let endpoint = Endpoint {
        url: format!("http://127.0.0.1:{port}/releases/latest"),
        timeout: Duration::from_secs(30),
    };
    assert!(block_on(latest(endpoint, Some(TAG))).is_err());
}

#[test]
fn a_redirect_is_an_error_and_is_not_followed() {
    let github = FakeGitHub::start();
    github.answer_with_headers(302, "Location: /elsewhere\r\n", "");
    // What a client that follows the redirect would find.
    github.answer_with_release(TAG);
    assert!(ask_for_latest(&github).is_err());
    assert_eq!(github.requests().len(), 1);
}

#[test]
fn a_release_is_newer_only_than_versions_before_it() {
    let release = version("v0.2026.12.25.17.04.sublight_01");
    for (installed, is_newer) in [
        ("v0.2026.11.30.09.00.sublight_00", true),
        ("v0.2026.12.25.17.04.sublight_00", true),
        ("v0.2026.12.25.17.04.sublight_01", false),
        ("v0.2026.12.25.17.04.sublight_02", false),
        ("v0.2027.01.01.00.00.sublight_00", false),
        ("a local build", false),
    ] {
        assert_eq!(release.is_newer_than(installed), is_newer, "{installed}");
    }
}

#[test]
fn only_an_offline_build_may_ask() {
    {
        let _offline = warp_core::offline::override_offline(true);
        let endpoint = Endpoint::allowed().expect("the offline build may ask");
        assert_eq!(endpoint.url, brand::LATEST_RELEASE_API_URL);
        assert_eq!(endpoint.timeout, Duration::from_secs(10));
    }
    let _online = warp_core::offline::override_offline(false);
    assert!(Endpoint::allowed().is_none());
}
