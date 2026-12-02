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
