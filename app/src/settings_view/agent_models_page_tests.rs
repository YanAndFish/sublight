use ai::api_keys::{CustomEndpointDefinitions, CustomEndpointModel, CustomEndpointSchema};
use settings::Setting as _;
use settings_value::SettingsValue as _;
use warp_core::offline::override_offline;
use warp_server_auth::auth_state::AuthStateProvider;
use warpui::keymap::{BindingDescription, Context, DescriptionContext};
use warpui::platform::WindowStyle;
use warpui::{App, WindowId};

use super::*;
use crate::offline_ui;
use crate::settings_view::custom_inference_modal::CustomEndpointModalAction;
use crate::settings_view::keybindings::KeybindingChangedNotifier;
use crate::settings_view::settings_page::FilteredPageType;
use crate::settings_view::warp_agent_page::{self, WarpAgentPageAction};
use crate::test_util::settings::initialize_settings_for_tests;
use crate::workspaces::user_workspaces::UserWorkspaces;

const LOCAL_URL: &str = "http://localhost:11434/v1";
const PUBLIC_URL: &str = "https://models.example.invalid/v1";

fn init_app(app: &mut App) {
    initialize_settings_for_tests(app);
    app.add_singleton_model(|_| Appearance::mock());
    app.add_singleton_model(|_| AuthStateProvider::new_for_test());
    app.add_singleton_model(|_| KeybindingChangedNotifier::new());
    app.add_singleton_model(|_| ToastStack);
}

fn add_page(app: &mut App) -> ViewHandle<AgentModelsPageView> {
    app.add_window(WindowStyle::NotStealFocus, AgentModelsPageView::new)
        .1
}

fn engine(app: &App) -> AgentEngine {
    app.read(|ctx| AISettings::as_ref(ctx).agent_engine)
}

fn set_engine(app: &mut App, engine: AgentEngine) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        settings
            .agent_engine
            .set_value(engine, ctx)
            .expect("the setting is written");
    });
}

/// The widgets the page shows for `query`, and whether its title is still shown.
fn search(app: &mut App, page: &ViewHandle<AgentModelsPageView>, query: &str) -> (usize, bool) {
    page.update(app, |view, ctx| {
        view.update_filter(query, ctx);
        let FilteredPageType::Uncategorized { widgets, title, .. } = view.page.get_filtered()
        else {
            panic!("the page is a list of widgets");
        };
        (widgets.len(), title.is_some())
    })
}

fn endpoints_text(app: &App, page: &ViewHandle<AgentModelsPageView>) -> String {
    page.read(app, |view, ctx| {
        EndpointsWidget
            .render(view, Appearance::as_ref(ctx), ctx)
            .debug_text_content()
            .unwrap_or_default()
    })
}

fn local_endpoint_without_key() -> CustomEndpointModalEvent {
    CustomEndpointModalEvent::AddEndpoint {
        name: "Local server".to_owned(),
        url: LOCAL_URL.to_owned(),
        api_key: String::new(),
        schema: CustomEndpointSchema::OpenaiChatCompletions,
        models: vec![("llama3".to_owned(), None, None, None)],
    }
}

#[test]
fn search_keeps_one_row_and_the_page_title() {
    App::test((), |mut app| async move {
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        init_app(&mut app);
        let page = add_page(&mut app);

        assert_eq!(search(&mut app, &page, "api keys"), (1, true));
        assert_eq!(search(&mut app, &page, "external agent"), (1, true));
        assert_eq!(search(&mut app, &page, "new conversations"), (1, true));
        assert_eq!(search(&mut app, &page, "autodetect"), (1, true));
        assert_eq!(search(&mut app, &page, "agent prompts terminal"), (1, true));
        assert_eq!(search(&mut app, &page, ""), (3, true));
    })
}

const AGENT_PROMPT_AUTODETECTION_LABEL: &str = "Autodetect agent prompts in terminal input";

/// The text of the rows the page shows with no search.
fn page_text(app: &mut App, page: &ViewHandle<AgentModelsPageView>) -> String {
    page.update(app, |view, ctx| {
        view.update_filter("", ctx);
        let FilteredPageType::Uncategorized { widgets, .. } = view.page.get_filtered() else {
            panic!("the page is a list of widgets");
        };
        widgets
            .iter()
            .filter_map(|widget| {
                widget
                    .render(view, Appearance::as_ref(ctx), ctx)
                    .debug_text_content()
            })
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn agent_prompt_autodetection(app: &App) -> bool {
    app.read(|ctx| AISettings::as_ref(ctx).is_nld_in_terminal_enabled(ctx))
}

#[test]
fn the_agent_prompt_autodetection_toggle_is_shown_off_and_flips_the_setting() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        init_app(&mut app);
        let page = add_page(&mut app);
        let text = page_text(&mut app, &page);
        assert!(text.contains(AGENT_PROMPT_AUTODETECTION_LABEL), "{text}");
        assert!(!agent_prompt_autodetection(&app));

        let toggle = |app: &mut App| {
            page.update(app, |view, ctx| {
                view.handle_action(&AgentModelsPageAction::ToggleAgentPromptAutodetection, ctx);
            });
        };
        toggle(&mut app);
        assert!(agent_prompt_autodetection(&app));
        toggle(&mut app);
        assert!(!agent_prompt_autodetection(&app));
    })
}

#[test]
fn the_agent_prompt_autodetection_toggle_changes_nothing_while_ai_is_off() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        init_app(&mut app);
        let page = add_page(&mut app);
        let set_ai = |app: &mut App, enabled: bool| {
            AISettings::handle(&*app).update(app, |settings, ctx| {
                settings
                    .is_any_ai_enabled
                    .set_value(enabled, ctx)
                    .expect("the setting is written");
            });
        };

        set_ai(&mut app, false);
        page.update(&mut app, |view, ctx| {
            view.handle_action(&AgentModelsPageAction::ToggleAgentPromptAutodetection, ctx);
        });
        set_ai(&mut app, true);

        assert!(!agent_prompt_autodetection(&app));
    })
}

#[test]
fn the_agent_prompt_autodetection_toggle_is_left_out_without_the_agent_view() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(false);
        init_app(&mut app);
        let page = add_page(&mut app);

        assert!(!page_text(&mut app, &page).contains(AGENT_PROMPT_AUTODETECTION_LABEL));
        assert_eq!(search(&mut app, &page, "autodetect"), (0, true));
    })
}

/// The command palette entries that toggle agent prompt autodetection.
fn agent_prompt_autodetection_palette_entries(
    app: &App,
    window_id: WindowId,
    view_id: warpui::EntityId,
) -> Vec<String> {
    app.read(|ctx| {
        ctx.key_bindings_for_view(window_id, view_id)
            .into_iter()
            .filter(|binding| {
                matches!(
                    (**binding.action).as_any().downcast_ref::<SettingsAction>(),
                    Some(SettingsAction::WarpAgent(
                        WarpAgentPageAction::ToggleNLDInTerminal
                    ))
                )
            })
            .filter_map(|binding| binding.description)
            .map(|description| {
                description
                    .in_context(DescriptionContext::Default)
                    .to_owned()
            })
            .collect()
    })
}

#[test]
fn the_palette_offers_to_enable_agent_prompt_autodetection_offline() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let _agent_view = FeatureFlag::AgentView.override_enabled(true);
        init_app(&mut app);
        app.add_singleton_model(UserWorkspaces::default_mock);
        app.update(|ctx| {
            ctx.set_editable_binding_filter(offline_ui::is_binding_allowed);
            warp_agent_page::init_actions_from_parent_view(ctx, &id!("Workspace"), |action| action);
        });
        let (window_id, root) = app.add_window(WindowStyle::NotStealFocus, |_| WorkspaceContext);

        assert_eq!(
            agent_prompt_autodetection_palette_entries(&app, window_id, root.id()),
            [
                BindingDescription::new("Enable agent prompt autodetection in terminal input")
                    .in_context(DescriptionContext::Default)
                    .to_owned()
            ]
        );
    })
}

#[test]
fn choosing_an_engine_writes_the_setting_and_the_dropdown_follows_it() {
    App::test((), |mut app| async move {
        init_app(&mut app);
        let page = add_page(&mut app);
        let selected = |app: &App| {
            page.read(app, |view, ctx| {
                view.engine_dropdown.as_ref(ctx).selected_action()
            })
        };
        assert_eq!(engine(&app), AgentEngine::DirectModel);
        assert_eq!(
            selected(&app),
            Some(AgentModelsPageAction::SetEngine(AgentEngine::DirectModel))
        );

        page.update(&mut app, |view, ctx| {
            view.handle_action(
                &AgentModelsPageAction::SetEngine(AgentEngine::ExternalAgent),
                ctx,
            );
        });
        assert_eq!(engine(&app), AgentEngine::ExternalAgent);
        assert_eq!(
            selected(&app),
            Some(AgentModelsPageAction::SetEngine(AgentEngine::ExternalAgent))
        );

        // A change made elsewhere, such as from the command palette, shows in the dropdown.
        set_engine(&mut app, AgentEngine::DirectModel);
        assert_eq!(
            selected(&app),
            Some(AgentModelsPageAction::SetEngine(AgentEngine::DirectModel))
        );
    })
}

/// A root view whose keymap context is the workspace's, as far as the engine entries read it.
struct WorkspaceContext;

impl Entity for WorkspaceContext {
    type Event = ();
}

impl View for WorkspaceContext {
    fn ui_name() -> &'static str {
        "Workspace"
    }

    fn render(&self, _: &AppContext) -> Box<dyn Element> {
        warpui::elements::Empty::new().finish()
    }

    fn keymap_context(&self, app: &AppContext) -> Context {
        let mut context = Self::default_keymap_context();
        context.set.insert(flags::IS_ANY_AI_ENABLED);
        context.set.insert(agent_engine_context_flag(
            AISettings::as_ref(app).agent_engine,
        ));
        context
    }
}

impl TypedActionView for WorkspaceContext {
    type Action = ();
}

/// An engine's command palette entry, as the palette shows it.
fn palette_entry(engine: AgentEngine) -> String {
    BindingDescription::new(engine_palette_description(engine))
        .in_context(DescriptionContext::Default)
        .to_owned()
}

fn engine_palette_entries(
    app: &App,
    window_id: WindowId,
    view_id: warpui::EntityId,
) -> Vec<String> {
    let entries: Vec<_> = AgentEngine::iter().map(palette_entry).collect();
    app.read(|ctx| {
        ctx.key_bindings_for_view(window_id, view_id)
            .into_iter()
            .filter_map(|binding| binding.description)
            .map(|description| {
                description
                    .in_context(DescriptionContext::Default)
                    .to_owned()
            })
            .filter(|description| entries.contains(description))
            .collect()
    })
}

#[test]
fn the_palette_offers_the_engine_not_in_use_offline() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        init_app(&mut app);
        app.update(|ctx| {
            ctx.set_editable_binding_filter(offline_ui::is_binding_allowed);
            init_actions_from_parent_view(ctx, &id!("Workspace"), |action| action);
        });
        let (window_id, root) = app.add_window(WindowStyle::NotStealFocus, |_| WorkspaceContext);
        for engine in AgentEngine::iter() {
            assert!(!offline_ui::hides_toggle_setting(
                engine_palette_description(engine)
            ));
        }

        assert_eq!(
            engine_palette_entries(&app, window_id, root.id()),
            [palette_entry(AgentEngine::ExternalAgent)]
        );

        set_engine(&mut app, AgentEngine::ExternalAgent);
        assert_eq!(
            engine_palette_entries(&app, window_id, root.id()),
            [palette_entry(AgentEngine::DirectModel)]
        );
    })
}

#[test]
fn the_palette_has_no_engine_entries_online() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        init_app(&mut app);
        app.update(|ctx| init_actions_from_parent_view(ctx, &id!("Workspace"), |action| action));
        let (window_id, root) = app.add_window(WindowStyle::NotStealFocus, |_| WorkspaceContext);
        assert!(engine_palette_entries(&app, window_id, root.id()).is_empty());
    })
}

#[test]
fn a_local_endpoint_without_a_key_is_stored_and_listed_as_unencrypted() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        init_app(&mut app);
        let page = add_page(&mut app);

        page.update(&mut app, |view, ctx| {
            view.handle_endpoint_form_event(&local_endpoint_without_key(), ctx);
        });

        app.read(|ctx| {
            let [endpoint] = ApiKeyManager::as_ref(ctx).custom_endpoints() else {
                panic!("expected one endpoint");
            };
            assert_eq!(endpoint.url, LOCAL_URL);
            assert_eq!(endpoint.api_key, "");
            assert_eq!(endpoint.models[0].name, "llama3");
            assert_eq!(AISettings::as_ref(ctx).custom_endpoints.value().len(), 1);
        });
        let text = endpoints_text(&app, &page);
        assert!(text.contains("Local server"), "{text}");
        assert!(text.contains("localhost:11434"), "{text}");
        assert!(text.contains("Not encrypted"), "{text}");
        page.read(&app, |view, _| {
            assert_eq!(view.edit_endpoint_buttons.len(), 1);
        });
    })
}

#[test]
fn only_plain_http_endpoints_are_marked_unencrypted() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        init_app(&mut app);
        let page = add_page(&mut app);
        app.update(|ctx| {
            custom_endpoints::add(
                CustomEndpointParams {
                    name: "Hosted".to_owned(),
                    url: PUBLIC_URL.to_owned(),
                    api_key: "sk-fake-agent-models-page-key".to_owned(),
                    models: vec![("hosted-model".to_owned(), None, None, None)],
                    schema: CustomEndpointSchema::OpenaiChatCompletions,
                },
                ctx,
            )
        })
        .expect("a valid endpoint is saved");

        let text = endpoints_text(&app, &page);
        assert!(text.contains("models.example.invalid"), "{text}");
        assert!(!text.contains("Not encrypted"), "{text}");
        assert!(
            !text.contains("sk-fake"),
            "the list never shows a key: {text}"
        );
    })
}

#[test]
fn ignored_settings_entries_are_reported_above_the_list() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        init_app(&mut app);
        let page = add_page(&mut app);
        let entry = |url: &str, config_key: &str| {
            serde_json::json!({
                "name": "Endpoint",
                "base_url": url,
                "models": [{ "name": "model", "config_key": config_key }],
            })
        };
        let stored = serde_json::json!({
            "endpoint-kept": entry(PUBLIC_URL, "key-kept"),
            "endpoint-public-http": entry("http://models.example.invalid/v1", "key-http"),
            "endpoint-reused-key": entry("https://other.example.invalid/v1", "key-kept"),
        });
        let loaded = CustomEndpointDefinitions::from_file_value(&stored).expect("entries load");
        ApiKeyManager::handle(&app).update(&mut app, |manager, ctx| {
            manager.set_custom_endpoint_definitions(loaded, ctx);
        });

        let text = endpoints_text(&app, &page);
        assert!(
            text.contains(
                "2 endpoints in the settings file were ignored because they are invalid."
            ),
            "{text}"
        );
    })
}

fn hosted_endpoint(name: &str, api_key: &str) -> CustomEndpointParams {
    CustomEndpointParams {
        name: name.to_owned(),
        url: PUBLIC_URL.to_owned(),
        api_key: api_key.to_owned(),
        models: vec![(format!("{name}-model"), None, None, None)],
        schema: CustomEndpointSchema::OpenaiChatCompletions,
    }
}

/// Adds the endpoints named `names`, each with its own key, and returns them in list order.
fn add_hosted_endpoints(app: &mut App, names: &[&str]) {
    for name in names {
        app.update(|ctx| {
            custom_endpoints::add(hosted_endpoint(name, &format!("sk-fake-{name}")), ctx)
        })
        .expect("a valid endpoint is saved");
    }
}

/// Takes the first endpoint out the way an edit of the settings file in another program does.
fn remove_first_endpoint_outside_the_app(app: &mut App) {
    AISettings::handle(&*app).update(app, |settings, ctx| {
        let mut definitions = settings.custom_endpoints.value().clone();
        let first = definitions.id_at(0).cloned().expect("an endpoint exists");
        definitions.remove(&first);
        settings
            .custom_endpoints
            .load_value(definitions.clone(), true, ctx)
            .expect("the setting is loaded");
        ApiKeyManager::handle(ctx).update(ctx, |manager, ctx| {
            manager.set_custom_endpoint_definitions(definitions, ctx);
        });
    });
}

/// Each endpoint's name and key, in list order.
fn endpoints_and_keys(app: &App) -> Vec<(String, String)> {
    app.read(|ctx| {
        ApiKeyManager::as_ref(ctx)
            .custom_endpoints()
            .iter()
            .map(|endpoint| (endpoint.name.clone(), endpoint.api_key.clone()))
            .collect()
    })
}

fn named(endpoints: &[(&str, &str)]) -> Vec<(String, String)> {
    endpoints
        .iter()
        .map(|(name, key)| (name.to_string(), key.to_string()))
        .collect()
}

#[test]
fn saving_an_edit_after_the_settings_file_changed_saves_the_endpoint_being_edited() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        init_app(&mut app);
        let page = add_page(&mut app);
        add_hosted_endpoints(&mut app, &["first", "second", "third"]);
        page.update(&mut app, |view, ctx| {
            view.handle_action(&AgentModelsPageAction::OpenEditEndpointModal(1), ctx);
        });

        remove_first_endpoint_outside_the_app(&mut app);
        let edited = hosted_endpoint("second", "sk-fake-edited");
        page.update(&mut app, |view, ctx| {
            view.handle_endpoint_form_event(
                &CustomEndpointModalEvent::SaveEndpoint {
                    index: 1,
                    name: "second, edited".to_owned(),
                    url: edited.url,
                    api_key: edited.api_key,
                    schema: edited.schema,
                    models: edited.models,
                },
                ctx,
            );
        });

        assert_eq!(
            endpoints_and_keys(&app),
            named(&[
                ("second, edited", "sk-fake-edited"),
                ("third", "sk-fake-third")
            ])
        );
    })
}

#[test]
fn confirming_a_removal_after_the_settings_file_changed_removes_the_endpoint_shown() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        init_app(&mut app);
        let page = add_page(&mut app);
        add_hosted_endpoints(&mut app, &["first", "second", "third"]);
        page.update(&mut app, |view, ctx| {
            view.handle_action(&AgentModelsPageAction::OpenEditEndpointModal(1), ctx);
            view.handle_endpoint_form_event(
                &CustomEndpointModalEvent::RemoveEndpoint { index: 1 },
                ctx,
            );
        });

        remove_first_endpoint_outside_the_app(&mut app);
        page.update(&mut app, |view, ctx| {
            view.handle_remove_dialog_event(
                &RemoveCustomEndpointConfirmationDialogEvent::Confirm(1),
                ctx,
            );
        });

        assert_eq!(
            endpoints_and_keys(&app),
            named(&[("third", "sk-fake-third")])
        );
    })
}

#[test]
fn while_the_settings_file_is_invalid_endpoints_cannot_be_added() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        init_app(&mut app);
        let page = add_page(&mut app);
        ApiKeyManager::handle(&app).update(&mut app, |manager, ctx| {
            manager.invalidate_custom_endpoint_definitions(ctx);
        });

        let added = hosted_endpoint("hosted", "sk-fake-hosted");
        page.update(&mut app, |view, ctx| {
            view.handle_endpoint_form_event(
                &CustomEndpointModalEvent::AddEndpoint {
                    name: added.name,
                    url: added.url,
                    api_key: added.api_key,
                    schema: added.schema,
                    models: added.models,
                },
                ctx,
            );
        });

        app.read(|ctx| {
            assert!(!ApiKeyManager::as_ref(ctx).custom_endpoint_settings_valid());
            assert!(AISettings::as_ref(ctx).custom_endpoints.value().is_empty());
        });
        page.read(&app, |view, ctx| {
            assert!(view.add_endpoint_button.as_ref(ctx).is_disabled());
        });
        let text = endpoints_text(&app, &page);
        assert!(text.contains("The settings file has errors"), "{text}");
    })
}

#[test]
fn a_hosted_endpoint_without_a_key_is_marked_as_missing_one() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        init_app(&mut app);
        let page = add_page(&mut app);
        let stored = serde_json::json!({
            "endpoint-hosted": {
                "name": "Hosted",
                "base_url": PUBLIC_URL,
                "models": [{ "name": "model", "config_key": "config-hosted" }],
            },
            "endpoint-local": {
                "name": "Local",
                "base_url": LOCAL_URL,
                "models": [{ "name": "model", "config_key": "config-local" }],
            },
        });
        let loaded = CustomEndpointDefinitions::from_file_value(&stored).expect("entries load");
        ApiKeyManager::handle(&app).update(&mut app, |manager, ctx| {
            manager.set_custom_endpoint_definitions(loaded, ctx);
        });

        let text = endpoints_text(&app, &page);
        assert_eq!(text.matches("No API key").count(), 1, "{text}");
    })
}

/// Owns an endpoint form and records what it emits.
struct FormHarness {
    form: ViewHandle<CustomEndpointModal>,
    events: Vec<CustomEndpointModalEvent>,
}

impl FormHarness {
    fn new(ctx: &mut ViewContext<Self>) -> Self {
        let form = ctx.add_typed_action_view(|ctx| CustomEndpointModal::new(None, None, ctx));
        ctx.subscribe_to_view(&form, |me, _, event, _| me.events.push(event.clone()));
        Self {
            form,
            events: Vec::new(),
        }
    }
}

impl Entity for FormHarness {
    type Event = ();
}

impl View for FormHarness {
    fn ui_name() -> &'static str {
        "EndpointFormHarness"
    }

    fn render(&self, _: &AppContext) -> Box<dyn Element> {
        ChildView::new(&self.form).finish()
    }
}

impl TypedActionView for FormHarness {
    type Action = ();
}

#[test]
fn editing_an_endpoint_of_another_protocol_offline_keeps_its_protocol() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        init_app(&mut app);
        let (_, harness) = app.add_window(WindowStyle::NotStealFocus, FormHarness::new);
        let endpoint = CustomEndpoint {
            name: "Responses endpoint".to_owned(),
            url: PUBLIC_URL.to_owned(),
            api_key: "sk-fake-agent-models-page-key".to_owned(),
            models: vec![CustomEndpointModel {
                name: "model".to_owned(),
                alias: None,
                config_key: "config-key".to_owned(),
                context_window: None,
            }],
            schema: CustomEndpointSchema::OpenaiResponses,
        };

        harness.update(&mut app, |harness, ctx| {
            harness.form.update(ctx, |form, ctx| {
                form.prefill(Some(&endpoint), Some(0), ctx);
                form.handle_action(&CustomEndpointModalAction::Save, ctx);
            });
        });

        harness.read(&app, |harness, _| {
            let [CustomEndpointModalEvent::SaveEndpoint { index, schema, .. }] =
                harness.events.as_slice()
            else {
                panic!("expected one save, got {:?}", harness.events);
            };
            assert_eq!(*index, 0);
            assert_eq!(*schema, CustomEndpointSchema::OpenaiResponses);
        });
    })
}
