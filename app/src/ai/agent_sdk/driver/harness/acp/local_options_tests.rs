use futures::executor::block_on;
use futures::io::{AsyncReadExt as _, Cursor};
use serde_json::json;

use super::*;

/// OpenCode's `configOptions` for a new session, as recorded (docs/fork/opencode-acp.md).
fn opencode_config_options(model: &str) -> Value {
    json!([
        {"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": model,
         "options": [{"value": "provider/model-a", "name": "provider/Model A"},
                     {"value": "provider/model-b", "name": "provider/Model B"}]},
        {"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
         "currentValue": "default",
         "options": [{"value": "low", "name": "Low"}, {"value": "default", "name": "Default"}]},
        {"id": "mode", "name": "Session Mode", "category": "mode", "type": "select",
         "currentValue": "build",
         "options": [{"value": "build", "name": "Build", "description": "The default agent."},
                     {"value": "plan", "name": "Plan"}]}
    ])
}

fn options(model: &str) -> SessionOptions {
    SessionOptions::parse(&opencode_config_options(model)).unwrap()
}

fn value(value: &str, name: &str) -> OptionValue {
    OptionValue {
        value: value.to_owned(),
        name: name.to_owned(),
    }
}

fn model_a() -> OptionValue {
    value("provider/model-a", "provider/Model A")
}

fn model_b() -> OptionValue {
    value("provider/model-b", "provider/Model B")
}

fn model_choice(value: OptionValue) -> OptionChoice {
    OptionChoice {
        category: OptionCategory::Model,
        value,
    }
}

fn model_menu_of(
    state: &OptionsState,
    conversation_id: AIConversationId,
    is_new: bool,
) -> Option<OptionMenu> {
    state.menu(conversation_id, is_new, &OptionCategory::Model)
}

#[test]
fn settings_are_read_by_category_with_the_agents_names() {
    let options = options("provider/model-b");

    let model = options.get(&OptionCategory::Model).unwrap();
    assert_eq!(model.id, "model");
    assert_eq!(model.values, [model_a(), model_b()]);
    assert_eq!(model.current_value(), model_b());
    let effort = options.get(&OptionCategory::ThoughtLevel).unwrap();
    assert_eq!(effort.id, "effort");
    assert_eq!(effort.current_value(), value("default", "Default"));
    assert_eq!(
        options.get(&OptionCategory::Mode).unwrap().current_value(),
        value("build", "Build")
    );
}

#[test]
fn grouped_values_are_flattened_and_settings_that_are_not_selections_are_left_out() {
    let options = SessionOptions::parse(&json!([
        {"id": "model", "category": "model", "type": "select", "currentValue": "b",
         "options": [{"group": "one", "name": "One", "options": [{"value": "a", "name": "A"}]},
                     {"group": "two", "name": "Two", "options": [{"value": "b"}]}]},
        {"id": "fast", "category": "_fast", "type": "boolean", "currentValue": true},
        {"id": "broken", "category": "mode", "type": "select", "options": []}
    ]))
    .unwrap();

    let model = options.get(&OptionCategory::Model).unwrap();
    assert_eq!(model.values, [value("a", "A"), value("b", "b")]);
    assert_eq!(model.current_value(), value("b", "b"));
    assert_eq!(
        options.get(&OptionCategory::Other("_fast".to_owned())),
        None
    );
    assert_eq!(options.get(&OptionCategory::Mode), None);
}

#[test]
fn a_current_value_the_agent_does_not_list_is_named_by_itself() {
    let options = options("provider/unlisted");
    assert_eq!(
        options.get(&OptionCategory::Model).unwrap().current_value(),
        value("provider/unlisted", "provider/unlisted")
    );
}

#[test]
fn announcements_are_answers_with_settings_and_config_option_updates() {
    let config_options = opencode_config_options("provider/model-a");
    let answer = json!({"jsonrpc": "2.0", "id": 4, "result": {"configOptions": config_options}});
    let update = json!({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": "ses_1",
        "update": {"sessionUpdate": "config_option_update", "configOptions": config_options}}});
    let other_update = json!({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": "ses_1",
        "update": {"sessionUpdate": "agent_message_chunk", "configOptions": config_options}}});
    let request = json!({"jsonrpc": "2.0", "id": 0, "method": "session/request_permission",
        "params": {"configOptions": config_options}});
    let answer_without = json!({"jsonrpc": "2.0", "id": 5, "result": {"stopReason": "end_turn"}});

    assert_eq!(
        SessionOptions::announced_in(&answer),
        Some(options("provider/model-a"))
    );
    assert_eq!(
        SessionOptions::announced_in(&update),
        Some(options("provider/model-a"))
    );
    assert_eq!(SessionOptions::announced_in(&other_update), None);
    assert_eq!(SessionOptions::announced_in(&request), None);
    assert_eq!(SessionOptions::announced_in(&answer_without), None);
}

#[test]
fn a_choice_is_offered_only_by_a_setting_of_its_category_that_lists_its_value() {
    let options = options("provider/model-a");

    assert_eq!(
        options
            .offering(&model_choice(model_b()))
            .map(|option| option.id.as_str()),
        Some("model")
    );
    assert_eq!(
        options.offering(&model_choice(value("provider/gone", "Gone"))),
        None
    );
    let level = OptionChoice {
        category: OptionCategory::ThoughtLevel,
        value: model_b(),
    };
    assert_eq!(options.offering(&level), None);
}

#[test]
fn the_tap_passes_the_agents_output_through_and_keeps_its_announcements() {
    let config_options = opencode_config_options("provider/model-b");
    let output = [
        json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "ses_1",
            "configOptions": opencode_config_options("provider/model-a")}}),
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "ses_1",
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": "configOptions"}}}}),
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "ses_1",
            "update": {"sessionUpdate": "config_option_update", "configOptions": config_options}}}),
    ]
    .iter()
    .map(|message| format!("{message}\n"))
    .collect::<String>();

    let (mut stdout, announcements) = observe_announcements(Cursor::new(output.clone()));
    let mut passed = String::new();
    block_on(stdout.read_to_string(&mut passed)).unwrap();

    assert_eq!(passed, output);
    assert_eq!(
        *announcements.latest.lock(),
        Some(options("provider/model-b"))
    );
    let received: Vec<_> = std::iter::from_fn(|| announcements.received.try_recv().ok()).collect();
    assert_eq!(
        received,
        [options("provider/model-a"), options("provider/model-b")]
    );
}

#[test]
fn nothing_is_offered_before_any_session_announced_its_settings() {
    let state = OptionsState::default();
    assert_eq!(model_menu_of(&state, AIConversationId::new(), true), None);
    assert!(state.is_empty());
}

#[test]
fn a_new_conversation_is_offered_the_latest_list_at_the_agents_default() {
    let mut state = OptionsState::default();
    state.announce(AIConversationId::new(), options("provider/model-b"));

    assert_eq!(
        model_menu_of(&state, AIConversationId::new(), true),
        Some(OptionMenu {
            category: OptionCategory::Model,
            values: vec![model_a(), model_b()],
            current: None,
        })
    );
}

#[test]
fn a_conversation_with_an_earlier_session_is_offered_nothing_until_the_session_announces() {
    let mut state = OptionsState::default();
    state.announce(AIConversationId::new(), options("provider/model-a"));
    let earlier = AIConversationId::new();

    assert_eq!(model_menu_of(&state, earlier, false), None);
    state.start_session(earlier, false, async_channel::unbounded().0);
    assert_eq!(model_menu_of(&state, earlier, false), None);

    state.announce(earlier, options("provider/model-b"));
    assert_eq!(
        model_menu_of(&state, earlier, false).and_then(|menu| menu.current),
        Some(model_b())
    );
}

#[test]
fn a_starting_fresh_session_keeps_offering_the_latest_list() {
    let mut state = OptionsState::default();
    state.announce(AIConversationId::new(), options("provider/model-a"));
    let conversation = AIConversationId::new();

    state.start_session(conversation, true, async_channel::unbounded().0);

    assert_eq!(
        model_menu_of(&state, conversation, false).map(|menu| menu.values),
        Some(vec![model_a(), model_b()])
    );
}

#[test]
fn a_choice_made_before_the_session_shows_at_once_and_goes_to_the_session_when_it_starts() {
    let mut state = OptionsState::default();
    state.announce(AIConversationId::new(), options("provider/model-a"));
    let conversation = AIConversationId::new();

    state.choose(conversation, model_choice(model_b()));
    assert_eq!(
        model_menu_of(&state, conversation, true).and_then(|menu| menu.current),
        Some(model_b())
    );

    let (session, choices) = async_channel::unbounded();
    state.start_session(conversation, true, session);
    assert_eq!(choices.try_recv().ok(), Some(model_choice(model_b())));
    state.choose(conversation, model_choice(model_a()));
    assert_eq!(choices.try_recv().ok(), Some(model_choice(model_a())));
    assert!(choices.try_recv().is_err());
}

#[test]
fn the_choice_shows_until_settled_then_the_agents_value_does() {
    let mut state = OptionsState::default();
    let conversation = AIConversationId::new();
    state.announce(conversation, options("provider/model-a"));
    let current = |state: &OptionsState| {
        model_menu_of(state, conversation, false).and_then(|menu| menu.current)
    };

    state.choose(conversation, model_choice(model_b()));
    assert_eq!(current(&state), Some(model_b()));

    // Turned down: the agent's value stands.
    state.settle(conversation, &model_choice(model_b()));
    assert_eq!(current(&state), Some(model_a()));

    // Applied: the agent announces the value it took.
    state.choose(conversation, model_choice(model_b()));
    state.announce(conversation, options("provider/model-b"));
    state.settle(conversation, &model_choice(model_b()));
    assert_eq!(current(&state), Some(model_b()));
}

#[test]
fn settling_an_earlier_choice_keeps_a_later_one() {
    let mut state = OptionsState::default();
    let conversation = AIConversationId::new();
    state.announce(conversation, options("provider/model-a"));

    state.choose(conversation, model_choice(model_b()));
    state.choose(conversation, model_choice(model_a()));
    state.settle(conversation, &model_choice(model_b()));

    assert_eq!(
        model_menu_of(&state, conversation, false).and_then(|menu| menu.current),
        Some(model_a())
    );
}

#[test]
fn choices_made_between_sessions_wait_for_the_next_session() {
    let mut state = OptionsState::default();
    let conversation = AIConversationId::new();
    let (first, first_choices) = async_channel::unbounded();
    state.start_session(conversation, true, first);
    state.announce(conversation, options("provider/model-a"));

    state.end_session(conversation);
    state.choose(conversation, model_choice(model_b()));
    assert!(first_choices.try_recv().is_err());
    assert_eq!(
        model_menu_of(&state, conversation, false).and_then(|menu| menu.current),
        Some(model_b())
    );

    let (next, next_choices) = async_channel::unbounded();
    state.start_session(conversation, false, next);
    assert_eq!(next_choices.try_recv().ok(), Some(model_choice(model_b())));
}

#[test]
fn one_conversations_choice_and_values_never_reach_another() {
    let mut state = OptionsState::default();
    let first = AIConversationId::new();
    let second = AIConversationId::new();
    let (first_session, _first_choices) = async_channel::unbounded();
    let (second_session, second_choices) = async_channel::unbounded();
    state.start_session(first, true, first_session);
    state.start_session(second, true, second_session);
    state.announce(first, options("provider/model-a"));
    state.announce(second, options("provider/model-a"));

    state.choose(first, model_choice(model_b()));
    state.announce(first, options("provider/model-b"));

    assert!(second_choices.try_recv().is_err());
    assert_eq!(
        model_menu_of(&state, second, false).and_then(|menu| menu.current),
        Some(model_a())
    );
    assert_eq!(
        model_menu_of(&state, AIConversationId::new(), true).and_then(|menu| menu.current),
        None,
        "a new conversation starts at the agent's default, not the latest choice"
    );
}

#[test]
fn a_session_without_a_model_setting_offers_no_model_but_its_other_settings() {
    let mut state = OptionsState::default();
    let conversation = AIConversationId::new();
    let without_model = SessionOptions::parse(&json!([
        {"id": "mode", "category": "mode", "type": "select", "currentValue": "build",
         "options": [{"value": "build", "name": "Build"}]}
    ]))
    .unwrap();

    state.announce(conversation, without_model);

    assert_eq!(model_menu_of(&state, conversation, false), None);
    assert_eq!(model_menu_of(&state, AIConversationId::new(), true), None);
    assert_eq!(
        state
            .menu(conversation, false, &OptionCategory::Mode)
            .and_then(|menu| menu.current),
        Some(value("build", "Build"))
    );
}

#[test]
fn a_forgotten_conversation_is_offered_nothing() {
    let mut state = OptionsState::default();
    let conversation = AIConversationId::new();
    state.announce(conversation, options("provider/model-a"));

    state.forget(conversation);

    assert_eq!(model_menu_of(&state, conversation, false), None);
}
