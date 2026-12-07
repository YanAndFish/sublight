use futures::executor::block_on;
use futures::{FutureExt as _, join, pin_mut, select};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::super::super::connection::tests::{FakeAgent, connect, rejecting_handler};
use super::*;

const OTHER: AgentKind = AgentKind::named("other-agent");

fn link(updated_at: Option<&str>) -> SessionLink {
    SessionLink {
        agent: AgentKind::OPENCODE,
        session_id: "ses_earlier".to_owned(),
        cwd: PathBuf::from("/work"),
        updated_at: updated_at.map(str::to_owned),
        turn_open: false,
    }
}

/// A link saved while a turn of this app was running in the session.
fn link_with_open_turn(updated_at: Option<&str>) -> SessionLink {
    SessionLink {
        turn_open: true,
        ..link(updated_at)
    }
}

fn listed(updated_at: Option<&str>) -> Listing {
    Listing::Listed {
        updated_at: updated_at.map(str::to_owned),
    }
}

#[test]
fn only_the_kind_of_agent_that_opened_a_session_in_its_directory_is_asked_to_reopen_it() {
    let linked = link(None);
    let other_kind = SessionLink {
        agent: OTHER,
        ..link(None)
    };
    let cases = [
        (None, "/work", true, Err(FreshReason::NoLink)),
        (
            Some(&other_kind),
            "/work",
            true,
            Err(FreshReason::OtherAgent),
        ),
        (
            Some(&linked),
            "/elsewhere",
            true,
            Err(FreshReason::OtherDirectory),
        ),
        (
            Some(&linked),
            "/work",
            false,
            Err(FreshReason::CannotReopen),
        ),
        (Some(&linked), "/work", true, Ok(&linked)),
    ];
    for (link, cwd, can_reopen, expected) in cases {
        assert_eq!(
            session_to_reopen(link, &AgentKind::OPENCODE, Path::new(cwd), can_reopen),
            expected,
            "{link:?} in {cwd}, can reopen: {can_reopen}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_session_opened_through_a_symbolic_link_is_reopened_in_the_directory_it_names() {
    let dir = TempDir::new().unwrap();
    let real = dir.path().join("real");
    let alias = dir.path().join("alias");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let linked = SessionLink {
        cwd: alias,
        ..link(None)
    };
    let missing = SessionLink {
        cwd: dir.path().join("gone"),
        ..link(None)
    };

    assert_eq!(
        session_to_reopen(Some(&linked), &AgentKind::OPENCODE, &real, true),
        Ok(&linked)
    );
    assert_eq!(
        session_to_reopen(Some(&missing), &AgentKind::OPENCODE, &missing.cwd, true),
        Ok(&missing)
    );
    assert_eq!(
        session_to_reopen(Some(&missing), &AgentKind::OPENCODE, &real, true),
        Err(FreshReason::OtherDirectory)
    );
}

#[test]
fn a_reopened_session_is_compared_with_its_last_update_only_when_both_are_known() {
    let cases = [
        (
            link(Some("t1")),
            listed(Some("t1")),
            SessionChange::Unchanged,
        ),
        (
            link(Some("t1")),
            listed(Some("t2")),
            SessionChange::ChangedOutside,
        ),
        (link(None), listed(Some("t2")), SessionChange::Unknown),
        (link(Some("t1")), listed(None), SessionChange::Unknown),
        (
            link(Some("t1")),
            Listing::Unavailable,
            SessionChange::Unknown,
        ),
        (link(Some("t1")), Listing::Absent, SessionChange::Unknown),
        (
            link_with_open_turn(Some("t1")),
            listed(Some("t1")),
            SessionChange::Unknown,
        ),
        (
            link_with_open_turn(Some("t1")),
            listed(Some("t2")),
            SessionChange::Unknown,
        ),
        (
            link_with_open_turn(None),
            listed(Some("t2")),
            SessionChange::Unknown,
        ),
    ];
    for (link, listing, change) in cases {
        assert_eq!(
            reopen_outcome(&link, &listing, true),
            AttachOutcome::Resumed(change),
            "{link:?} listed as {listing:?}"
        );
    }
}

#[test]
fn a_session_the_agent_would_not_reopen_is_gone_only_when_it_is_no_longer_listed() {
    let cases = [
        (Listing::Absent, FreshReason::Gone),
        (listed(Some("t1")), FreshReason::Refused),
        (Listing::Unavailable, FreshReason::Refused),
    ];
    for (listing, reason) in cases {
        assert_eq!(
            reopen_outcome(&link(Some("t1")), &listing, false),
            AttachOutcome::Fresh(reason),
            "{listing:?}"
        );
    }
}

#[test]
fn only_a_session_changed_outside_or_lost_history_is_noted() {
    let noted = |outcome, has_history| attach_notice(outcome, has_history).is_some();
    for change in [SessionChange::Unchanged, SessionChange::Unknown] {
        assert!(!noted(AttachOutcome::Resumed(change), true));
    }
    assert!(noted(
        AttachOutcome::Resumed(SessionChange::ChangedOutside),
        true
    ));
    for reason in [
        FreshReason::NoLink,
        FreshReason::OtherAgent,
        FreshReason::OtherDirectory,
        FreshReason::CannotReopen,
        FreshReason::Gone,
        FreshReason::Refused,
    ] {
        assert!(noted(AttachOutcome::Fresh(reason), true), "{reason:?}");
        assert!(!noted(AttachOutcome::Fresh(reason), false), "{reason:?}");
    }
}

#[test]
fn a_saved_link_is_loaded_back_for_its_conversation_only() {
    let dir = std::env::temp_dir().join(format!("local-agent-links-{}", uuid::Uuid::new_v4()));
    let links = SessionLinks::at(dir.clone());
    let conversation = AIConversationId::new();
    let other = AIConversationId::new();

    links.save(conversation, &link(Some("t1")));
    links.save(conversation, &link(Some("t2")));

    assert_eq!(links.load(conversation), Some(link(Some("t2"))));
    assert_eq!(links.load(other), None);
    links.forget(conversation);
    assert_eq!(links.load(conversation), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_unreadable_link_is_ignored_until_a_new_one_is_saved_over_it() {
    let dir = TempDir::new().unwrap();
    let links = SessionLinks::at(dir.path().to_owned());
    let conversation = AIConversationId::new();
    std::fs::write(
        links.path(conversation),
        b"{\"agent\": \"opencode\", \"sess",
    )
    .unwrap();

    assert_eq!(links.load(conversation), None);
    links.save(conversation, &link(Some("t1")));
    assert_eq!(links.load(conversation), Some(link(Some("t1"))));
}

#[test]
fn a_link_saved_or_forgotten_through_one_pane_is_known_to_every_other() {
    let dir = TempDir::new().unwrap();
    let saving = SessionLinks::at(dir.path().to_owned());
    let asking = SessionLinks::at(dir.path().to_owned());
    let conversation = AIConversationId::new();

    assert!(!asking.has_link(conversation));
    saving.save(conversation, &link(None));
    assert!(asking.has_link(conversation));
    saving.forget(conversation);
    assert!(!asking.has_link(conversation));
}

#[test]
fn whether_a_conversation_has_a_link_is_read_from_the_disk_once() {
    let dir = TempDir::new().unwrap();
    let links = SessionLinks::at(dir.path().to_owned());
    let conversation = AIConversationId::new();
    std::fs::write(links.path(conversation), b"{}").unwrap();

    assert!(
        links.has_link(conversation),
        "a link file counts even when it cannot be read"
    );
    std::fs::remove_file(links.path(conversation)).unwrap();
    assert!(links.has_link(conversation));
}

#[test]
fn saves_racing_on_one_link_never_leave_it_unreadable() {
    let dir = TempDir::new().unwrap();
    let links = SessionLinks::at(dir.path().to_owned());
    let conversation = AIConversationId::new();
    links.save(conversation, &link(Some("first")));

    std::thread::scope(|scope| {
        for writer in 0..4 {
            let links = &links;
            scope.spawn(move || {
                for round in 0..50 {
                    links.save(conversation, &link(Some(&format!("{writer}-{round}"))));
                }
            });
        }
        scope.spawn(|| {
            for _ in 0..200 {
                assert!(links.load(conversation).is_some());
            }
        });
    });

    assert!(links.load(conversation).is_some());
    let files: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
}

/// What an agent process resuming `saved` later concludes when the agent lists the session as
/// last updated at `now`.
fn resumed(saved: &SessionLink, now: &str) -> SessionChange {
    match reopen_outcome(saved, &listed(Some(now)), true) {
        AttachOutcome::Resumed(change) => change,
        AttachOutcome::Fresh(reason) => panic!("{reason:?}"),
    }
}

#[test]
fn a_turn_that_ends_before_its_session_opening_is_handled_stays_open_until_it_is_listed() {
    let mut turns = EndedTurns::default();
    // The session's first turn ends, updating the session from t0 to t1, before the opening that
    // listed the session at t0 is handled.
    let first = turns.count();
    let opened = link(Some("t0")).with_turn_open();
    assert_eq!(resumed(&opened, "t1"), SessionChange::Unknown);

    let listed = turns.listed(link(Some("t1")), first, false);
    assert_eq!(resumed(&listed, "t1"), SessionChange::Unchanged);
    assert_eq!(resumed(&listed, "t2"), SessionChange::ChangedOutside);
}

#[test]
fn a_listing_overtaken_by_a_later_turn_leaves_the_turn_open() {
    let mut turns = EndedTurns::default();
    let first = turns.count();
    // A second turn starts and ends while the listing that follows the first is under way.
    let second = turns.count();

    let overtaken = turns.listed(link(Some("t1")), first, false);
    assert_eq!(resumed(&overtaken, "t2"), SessionChange::Unknown);
    let listed = turns.listed(link(Some("t2")), second, false);
    assert_eq!(resumed(&listed, "t2"), SessionChange::Unchanged);
}

#[test]
fn a_listing_that_comes_back_while_a_turn_runs_leaves_the_turn_open() {
    let mut turns = EndedTurns::default();
    let first = turns.count();

    let listed = turns.listed(link(Some("t1")), first, true);
    assert_eq!(resumed(&listed, "t2"), SessionChange::Unknown);
}

/// A `session/list` answer listing `session_ids`, each updated at `<id>-time`.
fn page(session_ids: &[&str], next_cursor: Option<&str>) -> Value {
    let sessions: Vec<Value> = session_ids
        .iter()
        .map(|id| json!({"sessionId": id, "cwd": "/work", "updatedAt": format!("{id}-time")}))
        .collect();
    json!({"result": {"sessions": sessions, "nextCursor": next_cursor}})
}

/// Answers the agent's next request with `answer`, a `result` or an `error`, and returns the
/// request.
async fn answer(agent: &mut FakeAgent, mut answer: Value) -> Value {
    let request = agent.next_message().await;
    answer["jsonrpc"] = "2.0".into();
    answer["id"] = request["id"].clone();
    agent.send(answer).await;
    request
}

#[test]
fn a_session_is_looked_for_page_after_page() {
    let (connection, _notifications, mut agent) = connect(rejecting_handler());
    block_on(async {
        let listing = list_session(&connection, "ses_wanted", Path::new("/work"));
        let pages = async {
            let first = answer(&mut agent, page(&["ses_a", "ses_b"], Some("c1"))).await;
            let second = answer(&mut agent, page(&["ses_wanted"], Some("c2"))).await;
            (first, second)
        };
        let (listing, (first, second)) = join!(listing, pages);

        assert_eq!(
            listing,
            Listing::Listed {
                updated_at: Some("ses_wanted-time".to_owned())
            }
        );
        assert_eq!(first["method"], "session/list");
        assert_eq!(first["params"], json!({"cwd": "/work"}));
        assert_eq!(second["params"], json!({"cwd": "/work", "cursor": "c1"}));
    });
}

#[test]
fn a_session_on_none_of_the_pages_is_absent() {
    // OpenCode gives a cursor with its last page too: the empty page after it ends the list.
    let (connection, _notifications, mut agent) = connect(rejecting_handler());
    block_on(async {
        let listing = list_session(&connection, "ses_wanted", Path::new("/work"));
        let pages = async {
            answer(&mut agent, page(&["ses_a"], Some("c1"))).await;
            answer(&mut agent, page(&[], Some("c2"))).await;
        };
        let (listing, ()) = join!(listing, pages);

        assert_eq!(listing, Listing::Absent);
    });
}

#[test]
fn listing_gives_up_after_its_last_page_to_read() {
    let (connection, _notifications, mut agent) = connect(rejecting_handler());
    let mut pages_read = 0;
    block_on(async {
        let listing = list_session(&connection, "ses_wanted", Path::new("/work")).fuse();
        let endless = async {
            loop {
                let cursor = format!("c{pages_read}");
                answer(&mut agent, page(&["ses_other"], Some(&cursor))).await;
                pages_read += 1;
            }
        }
        .fuse();
        pin_mut!(listing, endless);
        select! {
            listing = listing => assert_eq!(listing, Listing::Unavailable),
            () = endless => unreachable!(),
        }
    });
    assert_eq!(pages_read, MAX_LIST_PAGES);
}

#[test]
fn a_listing_the_agent_refuses_is_unavailable() {
    let (connection, _notifications, mut agent) = connect(rejecting_handler());
    block_on(async {
        let listing = list_session(&connection, "ses_wanted", Path::new("/work"));
        let refusal = answer(
            &mut agent,
            json!({"error": {"code": -32603, "message": "the listing failed"}}),
        );
        let (listing, _) = join!(listing, refusal);

        assert_eq!(listing, Listing::Unavailable);
    });
}
