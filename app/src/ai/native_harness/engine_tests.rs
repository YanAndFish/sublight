use std::path::PathBuf;

use settings::Setting as _;
use strum::IntoEnumIterator as _;
use tempfile::TempDir;
use warpui::App;

use super::*;
use crate::ai::agent_sdk::driver::harness::acp::local::link::{AgentKind, SessionLink};
use crate::settings::init_and_register_user_preferences;

/// A token the external agent mints for a conversation it answers.
const PLAIN_TOKEN: &str = "5f0c9b8e-7d0c-4d39-9a51-2b1f4f6d9e11";
/// A token the harness mints for a conversation it answers.
const HARNESS_TOKEN: &str = "native-harness:4a3c2e0d-1b9f-4c8e-8f6a-0d2c1b3a4e5f";

fn with_settings(app: &mut App) {
    app.update(init_and_register_user_preferences);
    app.add_singleton_model(AISettings::new_with_defaults);
}

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

fn engine(app: &App, conversation: Option<&AIConversation>, links: &SessionLinks) -> AgentEngine {
    app.read(|ctx| engine_for(conversation, links, ctx))
}

fn conversation(driver: ConversationDriver, token: Option<&str>) -> AIConversation {
    let mut conversation = AIConversation::with_driver(driver);
    if let Some(token) = token {
        conversation.set_server_conversation_token(token.to_owned());
    }
    conversation
}

fn save_link(links: &SessionLinks, conversation: &AIConversation) {
    links.save(
        conversation.id(),
        &SessionLink {
            agent: AgentKind::OPENCODE,
            session_id: "ses_1".to_owned(),
            cwd: PathBuf::from("/work"),
            updated_at: None,
            turn_open: false,
        },
    );
}

/// A conversation in one of the states the decision tells apart, and the engine it is pinned to
/// (`None` when it follows the setting).
struct Case {
    state: &'static str,
    driver: ConversationDriver,
    token: Option<&'static str>,
    linked: bool,
    pinned: Option<AgentEngine>,
}

const CASES: &[Case] = &[
    Case {
        state: "no engine has answered it",
        driver: ConversationDriver::Native,
        token: None,
        linked: false,
        pinned: None,
    },
    Case {
        state: "the external agent answered it, restored after a restart",
        driver: ConversationDriver::Native,
        token: Some(PLAIN_TOKEN),
        linked: true,
        pinned: Some(AgentEngine::ExternalAgent),
    },
    Case {
        state: "the external agent answered it in this session",
        driver: ConversationDriver::ExternalHarness,
        token: Some(PLAIN_TOKEN),
        linked: true,
        pinned: Some(AgentEngine::ExternalAgent),
    },
    Case {
        state: "the harness answered it",
        driver: ConversationDriver::Native,
        token: Some(HARNESS_TOKEN),
        linked: false,
        pinned: Some(AgentEngine::DirectModel),
    },
    Case {
        state: "the external agent failed before saving a link, in this session",
        driver: ConversationDriver::ExternalHarness,
        token: Some(PLAIN_TOKEN),
        linked: false,
        pinned: Some(AgentEngine::ExternalAgent),
    },
    Case {
        state: "the external agent failed before saving a link, restored after a restart",
        driver: ConversationDriver::Native,
        token: Some(PLAIN_TOKEN),
        linked: false,
        pinned: None,
    },
];

#[test]
fn a_new_conversation_follows_the_setting() {
    App::test((), |mut app| async move {
        with_settings(&mut app);
        let dir = TempDir::new().unwrap();
        let links = SessionLinks::at(dir.path().to_owned());
        assert_eq!(
            engine(&app, None, &links),
            AgentEngine::DirectModel,
            "the default"
        );
        for setting in AgentEngine::iter() {
            set_engine(&mut app, setting);
            assert_eq!(engine(&app, None, &links), setting);
        }
    });
}

#[test]
fn a_conversation_stays_with_the_engine_that_answered_it_and_otherwise_follows_the_setting() {
    App::test((), |mut app| async move {
        with_settings(&mut app);
        let dir = TempDir::new().unwrap();
        let links = SessionLinks::at(dir.path().to_owned());
        for case in CASES {
            let conversation = conversation(case.driver, case.token);
            if case.linked {
                save_link(&links, &conversation);
            }
            for setting in AgentEngine::iter() {
                set_engine(&mut app, setting);
                assert_eq!(
                    engine(&app, Some(&conversation), &links),
                    case.pinned.unwrap_or(setting),
                    "{} (setting {setting:?})",
                    case.state
                );
            }
        }
    });
}

#[test]
fn changing_the_setting_moves_only_unpinned_conversations() {
    App::test((), |mut app| async move {
        with_settings(&mut app);
        let dir = TempDir::new().unwrap();
        let links = SessionLinks::at(dir.path().to_owned());
        let harness = conversation(ConversationDriver::Native, Some(HARNESS_TOKEN));
        let external = conversation(ConversationDriver::Native, Some(PLAIN_TOKEN));
        save_link(&links, &external);
        let unanswered = conversation(ConversationDriver::Native, None);
        let engines =
            |app: &App| [&harness, &external, &unanswered].map(|c| engine(app, Some(c), &links));

        set_engine(&mut app, AgentEngine::DirectModel);
        assert_eq!(
            engines(&app),
            [
                AgentEngine::DirectModel,
                AgentEngine::ExternalAgent,
                AgentEngine::DirectModel
            ]
        );
        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert_eq!(
            engines(&app),
            [
                AgentEngine::DirectModel,
                AgentEngine::ExternalAgent,
                AgentEngine::ExternalAgent
            ]
        );
    });
}
