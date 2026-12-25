//! Settings for the engine that answers agent prompts and the model endpoints it calls.

use ai::api_keys::{
    ApiKeyManager, ApiKeyManagerEvent, CustomEndpoint, CustomEndpointId, CustomEndpointParams,
    custom_endpoint_allows_empty_key,
};
use settings::{Setting as _, ToggleableSetting as _};
use strum::IntoEnumIterator as _;
use url::Url;
use warp_core::features::FeatureFlag;
use warp_core::offline::is_offline;
use warp_core::ui::theme::color::internal_colors;
use warp_errors::report_if_error;
use warpui::elements::{
    Border, ChildView, ConstrainedBox, Container, CornerRadius, CrossAxisAlignment, Flex,
    MainAxisAlignment, MainAxisSize, ParentElement, Radius, Shrinkable, Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::keymap::{ContextPredicate, FixedBinding, Keystroke};
use warpui::ui_components::components::{Coords, UiComponentStyles};
use warpui::ui_components::switch::SwitchStateHandle;
use warpui::{
    Action, AppContext, Element, Entity, SingletonEntity, TypedActionView, View, ViewContext,
    ViewHandle, id,
};

use super::ai_shared::render_ai_feature_switch;
use super::custom_inference_modal::{
    CustomEndpointModal, CustomEndpointModalEvent, CustomEndpointModalViewState,
};
use super::remove_custom_endpoint_confirmation_dialog::{
    RemoveCustomEndpointConfirmationDialog, RemoveCustomEndpointConfirmationDialogEvent,
};
use super::settings_page::{
    CONTENT_FONT_SIZE, LocalOnlyIconState, MatchData, PageTitle, PageType, SettingsPageMeta,
    SettingsPageViewHandle, SettingsWidget, render_body_item,
};
use super::{SettingsAction, SettingsSection, ToggleState, flags};
use crate::ai::custom_endpoints;
use crate::ai::native_harness::engine::AgentEngine;
use crate::appearance::Appearance;
use crate::modal::{Modal, ModalEvent, ModalViewState};
use crate::settings::{AISettings, AISettingsChangedEvent};
use crate::ui_components::blended_colors;
use crate::ui_components::icons::Icon;
use crate::util::bindings::BindingGroup;
use crate::view_components::action_button::{ActionButton, ButtonSize, SecondaryTheme};
use crate::view_components::{DismissibleToast, Dropdown, DropdownItem};
use crate::workspace::ToastStack;

const PAGE_TITLE: &str = "Models";
const ENGINE_DROPDOWN_WIDTH: f32 = 200.;
const ENDPOINT_MODAL_WIDTH: f32 = 560.;
const ENDPOINT_MODAL_MAX_HEIGHT_PERCENTAGE: f32 = 0.8;

/// The keymap context flag present while `engine` answers new conversations.
pub(crate) fn agent_engine_context_flag(engine: AgentEngine) -> &'static str {
    match engine {
        AgentEngine::DirectModel => flags::AGENT_ENGINE_DIRECT_MODEL,
        AgentEngine::ExternalAgent => flags::AGENT_ENGINE_EXTERNAL_AGENT,
    }
}

/// The name of `engine` in the engine dropdown.
pub(crate) fn engine_label(engine: AgentEngine) -> &'static str {
    match engine {
        AgentEngine::DirectModel => "Model endpoint",
        AgentEngine::ExternalAgent => "External agent",
    }
}

fn engine_palette_description(engine: AgentEngine) -> &'static str {
    match engine {
        AgentEngine::DirectModel => "Set agent engine: model endpoint",
        AgentEngine::ExternalAgent => "Set agent engine: external agent",
    }
}

/// Registers a command palette entry per engine, each listed while another engine is selected.
pub fn init_actions_from_parent_view<T: Action + Clone>(
    app: &mut AppContext,
    context: &ContextPredicate,
    builder: fn(SettingsAction) -> T,
) {
    // Online the server answers every prompt, so the engine has no effect.
    if !is_offline() {
        return;
    }
    let ai_context = context.clone() & id!(flags::IS_ANY_AI_ENABLED);
    let bindings: Vec<FixedBinding> = AgentEngine::iter()
        .map(|engine| {
            FixedBinding::empty(
                engine_palette_description(engine),
                builder(SettingsAction::AgentModels(
                    AgentModelsPageAction::SetEngine(engine),
                )),
                ai_context.clone() & !id!(agent_engine_context_flag(engine)),
            )
            .with_group(BindingGroup::WarpAi.as_str())
        })
        .collect();
    app.register_fixed_bindings(bindings);
}

#[derive(Clone, Debug, PartialEq)]
pub enum AgentModelsPageAction {
    SetEngine(AgentEngine),
    OpenAddEndpointModal,
    OpenEditEndpointModal(usize),
    ToggleAgentPromptAutodetection,
}

pub enum AgentModelsPageEvent {
    /// The endpoint form or the removal dialog opened or closed. The settings view draws them above
    /// the page.
    ModalVisibilityChanged,
}

pub struct AgentModelsPageView {
    page: PageType<Self>,
    engine_dropdown: ViewHandle<Dropdown<AgentModelsPageAction>>,
    add_endpoint_button: ViewHandle<ActionButton>,
    /// One per endpoint, in list order.
    edit_endpoint_buttons: Vec<ViewHandle<ActionButton>>,
    endpoint_modal: CustomEndpointModalViewState,
    remove_endpoint_dialog: ViewHandle<RemoveCustomEndpointConfirmationDialog>,
    /// The endpoint the form edits. The form and the removal dialog report list positions, which a
    /// change to the settings file can shift while they are open.
    editing_endpoint: Option<CustomEndpointId>,
    /// The endpoint the removal dialog asks about.
    removing_endpoint: Option<CustomEndpointId>,
}

impl AgentModelsPageView {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        let engine_dropdown = ctx.add_typed_action_view(|ctx| {
            let mut dropdown = Dropdown::new(ctx);
            dropdown.set_top_bar_max_width(ENGINE_DROPDOWN_WIDTH);
            dropdown.set_menu_width(ENGINE_DROPDOWN_WIDTH, ctx);
            dropdown.set_items(
                AgentEngine::iter()
                    .map(|engine| {
                        DropdownItem::new(
                            engine_label(engine),
                            AgentModelsPageAction::SetEngine(engine),
                        )
                    })
                    .collect(),
                ctx,
            );
            dropdown
        });
        select_current_engine(&engine_dropdown, ctx);
        ctx.subscribe_to_model(&AISettings::handle(ctx), |me, _, event, ctx| {
            if matches!(event, AISettingsChangedEvent::AgentEngine { .. }) {
                select_current_engine(&me.engine_dropdown, ctx);
                ctx.notify();
            }
            if matches!(
                event,
                AISettingsChangedEvent::NLDInTerminalEnabled { .. }
                    | AISettingsChangedEvent::IsAnyAIEnabled { .. }
            ) {
                ctx.notify();
            }
        });
        ctx.subscribe_to_model(&ApiKeyManager::handle(ctx), |me, _, event, ctx| {
            if matches!(event, ApiKeyManagerEvent::KeysUpdated) {
                me.sync_endpoint_buttons(ctx);
                ctx.notify();
            }
        });

        let add_endpoint_button = ctx.add_typed_action_view(|_| {
            ActionButton::new("Add endpoint", SecondaryTheme)
                .with_icon(Icon::Plus)
                .with_size(ButtonSize::Small)
                .on_click(|ctx| {
                    ctx.dispatch_typed_action(AgentModelsPageAction::OpenAddEndpointModal);
                })
        });

        let endpoint_form =
            ctx.add_typed_action_view(|ctx| CustomEndpointModal::new(None, None, ctx));
        ctx.subscribe_to_view(&endpoint_form, |me, _, event, ctx| {
            me.handle_endpoint_form_event(event, ctx);
        });
        let endpoint_modal_view = ctx.add_typed_action_view(|ctx| {
            Modal::new(None, endpoint_form, ctx)
                .with_modal_style(UiComponentStyles {
                    width: Some(ENDPOINT_MODAL_WIDTH),
                    ..Default::default()
                })
                .with_header_style(UiComponentStyles {
                    padding: Some(Coords {
                        top: 24.,
                        bottom: 0.,
                        left: 24.,
                        right: 24.,
                    }),
                    font_size: Some(16.),
                    font_weight: Some(Weight::Bold),
                    ..Default::default()
                })
                .with_body_style(UiComponentStyles {
                    padding: Some(Coords {
                        top: 0.,
                        bottom: 24.,
                        left: 24.,
                        right: 0.,
                    }),
                    ..Default::default()
                })
                .with_background_opacity(100)
                .with_max_height_percentage(ENDPOINT_MODAL_MAX_HEIGHT_PERCENTAGE)
                .with_dismiss_on_click()
                .with_dismiss_keystroke(Keystroke::parse("escape").expect("a valid keystroke"))
        });
        ctx.subscribe_to_view(&endpoint_modal_view, |me, _, event, ctx| match event {
            ModalEvent::Close => me.close_endpoint_modal(ctx),
        });

        let remove_endpoint_dialog =
            ctx.add_typed_action_view(RemoveCustomEndpointConfirmationDialog::new);
        ctx.subscribe_to_view(&remove_endpoint_dialog, |me, _, event, ctx| {
            me.handle_remove_dialog_event(event, ctx);
        });

        let mut widgets: Vec<Box<dyn SettingsWidget<View = Self>>> =
            vec![Box::new(EngineWidget), Box::new(EndpointsWidget)];
        // The setting decides the terminal input only alongside the agent view.
        if FeatureFlag::AgentView.is_enabled() {
            widgets.push(Box::new(AgentPromptAutodetectionWidget::default()));
        }
        let mut me = Self {
            page: PageType::new_uncategorized(widgets, Some(PageTitle::new(PAGE_TITLE))),
            engine_dropdown,
            add_endpoint_button,
            edit_endpoint_buttons: Vec::new(),
            endpoint_modal: CustomEndpointModalViewState::new(ModalViewState::new(
                endpoint_modal_view,
            )),
            remove_endpoint_dialog,
            editing_endpoint: None,
            removing_endpoint: None,
        };
        me.sync_endpoint_buttons(ctx);
        me
    }

    pub fn get_modal_content(&self, app: &AppContext) -> Option<Box<dyn Element>> {
        if self.endpoint_modal.is_open() {
            Some(self.endpoint_modal.render())
        } else if self.remove_endpoint_dialog.as_ref(app).is_visible() {
            Some(ChildView::new(&self.remove_endpoint_dialog).finish())
        } else {
            None
        }
    }

    fn sync_endpoint_buttons(&mut self, ctx: &mut ViewContext<Self>) {
        let manager = ApiKeyManager::as_ref(ctx);
        let settings_valid = manager.custom_endpoint_settings_valid();
        let count = manager.custom_endpoints().len();
        self.add_endpoint_button.update(ctx, |button, ctx| {
            button.set_disabled(!settings_valid, ctx);
        });
        self.edit_endpoint_buttons.truncate(count);
        for index in self.edit_endpoint_buttons.len()..count {
            let button = ctx.add_typed_action_view(move |_| {
                ActionButton::new("Edit", SecondaryTheme)
                    .with_icon(Icon::Pencil)
                    .with_size(ButtonSize::Small)
                    .on_click(move |ctx| {
                        ctx.dispatch_typed_action(AgentModelsPageAction::OpenEditEndpointModal(
                            index,
                        ));
                    })
            });
            self.edit_endpoint_buttons.push(button);
        }
    }

    fn open_endpoint_modal(&mut self, editing: Option<usize>, ctx: &mut ViewContext<Self>) {
        let listed = editing.and_then(|index| {
            listed_endpoints(ctx)
                .nth(index)
                .map(|(id, endpoint)| (id.clone(), endpoint.clone()))
        });
        if editing.is_some() && listed.is_none() {
            return;
        }
        self.remove_endpoint_dialog
            .update(ctx, |dialog, ctx| dialog.hide(ctx));
        self.removing_endpoint = None;
        let (id, endpoint) = listed.unzip();
        let title = if endpoint.is_some() {
            "Edit endpoint"
        } else {
            "Add endpoint"
        };
        self.endpoint_modal.set_title(Some(title.to_owned()), ctx);
        self.endpoint_modal.prefill(endpoint.as_ref(), editing, ctx);
        self.editing_endpoint = id;
        self.endpoint_modal.open(ctx);
        ctx.emit(AgentModelsPageEvent::ModalVisibilityChanged);
        ctx.notify();
    }

    fn close_endpoint_modal(&mut self, ctx: &mut ViewContext<Self>) {
        self.endpoint_modal.close(ctx);
        ctx.emit(AgentModelsPageEvent::ModalVisibilityChanged);
        ctx.notify();
    }

    fn handle_endpoint_form_event(
        &mut self,
        event: &CustomEndpointModalEvent,
        ctx: &mut ViewContext<Self>,
    ) {
        let (result, done) = match event {
            CustomEndpointModalEvent::Close => {
                self.close_endpoint_modal(ctx);
                return;
            }
            CustomEndpointModalEvent::AddEndpoint {
                name,
                url,
                api_key,
                schema,
                models,
            } => {
                let params = CustomEndpointParams {
                    name: name.clone(),
                    url: url.clone(),
                    api_key: api_key.clone(),
                    models: models.clone(),
                    schema: *schema,
                };
                (
                    custom_endpoints::add(params, ctx).map(drop),
                    "Endpoint added",
                )
            }
            CustomEndpointModalEvent::SaveEndpoint {
                name,
                url,
                api_key,
                schema,
                models,
                ..
            } => {
                let params = CustomEndpointParams {
                    name: name.clone(),
                    url: url.clone(),
                    api_key: api_key.clone(),
                    models: models.clone(),
                    schema: *schema,
                };
                let result = match &self.editing_endpoint {
                    Some(id) => custom_endpoints::save_endpoint(id, params, ctx),
                    None => Err(anyhow::anyhow!("no endpoint is being edited")),
                };
                (result, "Endpoint saved")
            }
            CustomEndpointModalEvent::RemoveEndpoint { .. } => {
                let editing = self.editing_endpoint.clone();
                self.close_endpoint_modal(ctx);
                if let Some(id) = editing {
                    self.show_remove_dialog(id, ctx);
                }
                return;
            }
        };
        // A failed write leaves the form open with what the user typed.
        if result.is_ok() {
            self.close_endpoint_modal(ctx);
        }
        report_write(result, done, ctx);
    }

    fn show_remove_dialog(&mut self, id: CustomEndpointId, ctx: &mut ViewContext<Self>) {
        let Some((index, endpoint)) = listed_endpoints(ctx)
            .enumerate()
            .find(|(_, (listed, _))| **listed == id)
            .map(|(index, (_, endpoint))| (index, endpoint.clone()))
        else {
            return;
        };
        let labels = model_labels(&endpoint).collect();
        self.removing_endpoint = Some(id);
        self.remove_endpoint_dialog.update(ctx, |dialog, ctx| {
            dialog.show(index, endpoint.name, labels, ctx);
        });
        ctx.emit(AgentModelsPageEvent::ModalVisibilityChanged);
        ctx.notify();
    }

    fn handle_remove_dialog_event(
        &mut self,
        event: &RemoveCustomEndpointConfirmationDialogEvent,
        ctx: &mut ViewContext<Self>,
    ) {
        let removing = self.removing_endpoint.take();
        match event {
            RemoveCustomEndpointConfirmationDialogEvent::Confirm(_) => {
                if let Some(id) = removing {
                    let result = custom_endpoints::remove_endpoint(&id, ctx);
                    report_write(result, "Endpoint removed", ctx);
                }
            }
            RemoveCustomEndpointConfirmationDialogEvent::Cancel => {}
        }
        self.remove_endpoint_dialog
            .update(ctx, |dialog, ctx| dialog.hide(ctx));
        ctx.emit(AgentModelsPageEvent::ModalVisibilityChanged);
        ctx.notify();
    }
}

fn report_write(
    result: anyhow::Result<()>,
    done: &str,
    ctx: &mut ViewContext<AgentModelsPageView>,
) {
    let toast = match result {
        Ok(()) => DismissibleToast::success(done.to_owned()),
        Err(error) => {
            log::warn!("Could not change a model endpoint: {error:#}");
            DismissibleToast::error("Could not save the endpoint settings.".to_owned())
        }
    };
    let window_id = ctx.window_id();
    ToastStack::handle(ctx).update(ctx, |toast_stack, ctx| {
        toast_stack.add_ephemeral_toast(toast, window_id, ctx);
    });
}

fn select_current_engine(
    dropdown: &ViewHandle<Dropdown<AgentModelsPageAction>>,
    ctx: &mut ViewContext<AgentModelsPageView>,
) {
    let engine = AISettings::as_ref(ctx).agent_engine;
    dropdown.update(ctx, |dropdown, ctx| {
        dropdown.set_selected_by_action(AgentModelsPageAction::SetEngine(engine), ctx);
    });
}

/// The endpoints the page lists, each with its id.
fn listed_endpoints(
    app: &AppContext,
) -> impl Iterator<Item = (&CustomEndpointId, &CustomEndpoint)> {
    let manager = ApiKeyManager::as_ref(app);
    manager
        .custom_endpoint_definitions()
        .into_iter()
        .flat_map(|definitions| definitions.definitions().map(|(id, _)| id))
        .zip(manager.custom_endpoints())
}

fn model_labels(endpoint: &CustomEndpoint) -> impl Iterator<Item = String> + '_ {
    endpoint
        .models
        .iter()
        .map(|model| model.display_label().to_owned())
        .filter(|label| !label.trim().is_empty())
}

impl Entity for AgentModelsPageView {
    type Event = AgentModelsPageEvent;
}

impl TypedActionView for AgentModelsPageView {
    type Action = AgentModelsPageAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            AgentModelsPageAction::SetEngine(engine) => {
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings.agent_engine.set_value(*engine, ctx));
                });
            }
            AgentModelsPageAction::OpenAddEndpointModal => self.open_endpoint_modal(None, ctx),
            AgentModelsPageAction::OpenEditEndpointModal(index) => {
                self.open_endpoint_modal(Some(*index), ctx)
            }
            AgentModelsPageAction::ToggleAgentPromptAutodetection => {
                if !AISettings::as_ref(ctx).is_any_ai_enabled(ctx) {
                    return;
                }
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(
                        settings
                            .nld_in_terminal_enabled_internal
                            .toggle_and_save_value(ctx)
                    );
                });
            }
        }
    }
}

impl View for AgentModelsPageView {
    fn ui_name() -> &'static str {
        "AgentModelsSettingsPage"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        self.page.render(self, app)
    }
}

impl SettingsPageMeta for AgentModelsPageView {
    fn section() -> SettingsSection {
        SettingsSection::AgentModels
    }

    /// Online the server answers every prompt, so there is no engine or endpoint to configure here.
    fn should_render(&self, _ctx: &AppContext) -> bool {
        is_offline()
    }

    fn update_filter(&mut self, query: &str, ctx: &mut ViewContext<Self>) -> MatchData {
        self.page.update_filter(query, ctx)
    }

    fn scroll_to_widget(&mut self, widget_id: &'static str) {
        self.page.scroll_to_widget(widget_id)
    }

    fn clear_highlighted_widget(&mut self) {
        self.page.clear_highlighted_widget();
    }
}

impl From<ViewHandle<AgentModelsPageView>> for SettingsPageViewHandle {
    fn from(view_handle: ViewHandle<AgentModelsPageView>) -> Self {
        SettingsPageViewHandle::AgentModels(view_handle)
    }
}

struct EngineWidget;

impl SettingsWidget for EngineWidget {
    type View = AgentModelsPageView;

    fn search_terms(&self) -> &str {
        "agent engine model endpoint external agent new conversations"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        render_body_item::<AgentModelsPageAction>(
            "Agent engine".into(),
            None,
            LocalOnlyIconState::Hidden,
            ToggleState::Enabled,
            appearance,
            ChildView::new(&view.engine_dropdown).finish(),
            Some(
                "New conversations use this engine. A conversation keeps the engine that first \
                 answered it."
                    .to_owned(),
            ),
        )
    }
}

struct EndpointsWidget;

impl SettingsWidget for EndpointsWidget {
    type View = AgentModelsPageView;

    fn search_terms(&self) -> &str {
        "model endpoints endpoint api keys models custom inference openai chat completions \
         local server http url"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let manager = ApiKeyManager::as_ref(app);
        let mut column = Flex::column().with_child(render_body_item::<AgentModelsPageAction>(
            "Model endpoints".into(),
            None,
            LocalOnlyIconState::Hidden,
            ToggleState::Enabled,
            appearance,
            ChildView::new(&view.add_endpoint_button).finish(),
            Some(
                "Servers that speak the OpenAI Chat Completions API. Keys are stored in the \
                 system keychain. A server on this computer or a private network may use plain \
                 HTTP and no key."
                    .to_owned(),
            ),
        ));
        if !manager.custom_endpoint_settings_valid() {
            column.add_child(render_warning(
                "The settings file has errors, so endpoints cannot be changed here until it is \
                 fixed."
                    .to_owned(),
                appearance,
            ));
        }
        let ignored = manager
            .custom_endpoint_definitions()
            .map_or(0, |definitions| definitions.ignored_entries());
        if ignored > 0 {
            column.add_child(render_ignored_entries_warning(ignored, appearance));
        }
        let mut list = Flex::column().with_spacing(12.);
        for (endpoint, edit_button) in manager
            .custom_endpoints()
            .iter()
            .zip(&view.edit_endpoint_buttons)
        {
            list.add_child(render_endpoint_row(endpoint, edit_button, appearance));
        }
        column.add_child(
            Container::new(list.finish())
                .with_margin_bottom(16.)
                .finish(),
        );
        column.finish()
    }
}

#[derive(Default)]
struct AgentPromptAutodetectionWidget {
    toggle: SwitchStateHandle,
}

impl SettingsWidget for AgentPromptAutodetectionWidget {
    type View = AgentModelsPageView;

    fn search_terms(&self) -> &str {
        "autodetect agent prompts terminal input natural language detection autodetection"
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let ai_settings = AISettings::as_ref(app);
        let is_toggleable = ai_settings.is_any_ai_enabled(app);
        render_body_item::<AgentModelsPageAction>(
            "Autodetect agent prompts in terminal input".into(),
            None,
            LocalOnlyIconState::Hidden,
            is_toggleable.into(),
            appearance,
            render_ai_feature_switch(
                self.toggle.clone(),
                ai_settings.is_nld_in_terminal_enabled(app),
                is_toggleable,
                AgentModelsPageAction::ToggleAgentPromptAutodetection,
                app,
            ),
            Some(
                "Text typed in the terminal that reads as a prompt goes to the agent instead of \
                 running as a command."
                    .to_owned(),
            ),
        )
    }
}

fn render_ignored_entries_warning(count: usize, appearance: &Appearance) -> Box<dyn Element> {
    let message = match count {
        1 => "1 endpoint in the settings file was ignored because it is invalid.".to_owned(),
        count => {
            format!("{count} endpoints in the settings file were ignored because they are invalid.")
        }
    };
    let message = format!(
        "{message} Changing endpoints here removes them from the file and deletes their keys."
    );
    render_warning(message, appearance)
}

fn render_warning(message: String, appearance: &Appearance) -> Box<dyn Element> {
    let color = appearance.theme().ui_warning_color();
    let icon = ConstrainedBox::new(Icon::AlertTriangle.to_warpui_icon(color.into()).finish())
        .with_width(14.)
        .with_height(14.)
        .finish();
    let text = Text::new(message, appearance.ui_font_family(), CONTENT_FONT_SIZE)
        .with_color(color)
        .soft_wrap(true)
        .finish();
    Container::new(
        Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(8.)
            .with_child(icon)
            .with_child(Shrinkable::new(1., text).finish())
            .finish(),
    )
    .with_margin_bottom(12.)
    .finish()
}

fn render_endpoint_row(
    endpoint: &CustomEndpoint,
    edit_button: &ViewHandle<ActionButton>,
    appearance: &Appearance,
) -> Box<dyn Element> {
    let theme = appearance.theme();
    let text_color = theme.active_ui_text_color();
    let font = appearance.ui_font_family();

    let name = Text::new_inline(endpoint.name.clone(), font, appearance.ui_font_size())
        .with_style(Properties::default().weight(Weight::Semibold))
        .with_color(text_color.into())
        .finish();

    let address = Url::parse(&endpoint.url).ok();
    let host = address
        .as_ref()
        .and_then(|url| {
            let host = url.host_str()?;
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            })
        })
        .unwrap_or_else(|| endpoint.url.clone());
    let mut details = Flex::row().with_spacing(8.).with_child(
        Text::new_inline(
            format!("{host} · {}", endpoint.schema.display_name()),
            font,
            CONTENT_FONT_SIZE,
        )
        .with_color(blended_colors::text_sub(theme, theme.surface_1()))
        .finish(),
    );
    if address.is_some_and(|url| url.scheme() == "http") {
        details.add_child(
            Text::new_inline("Not encrypted (HTTP)", font, CONTENT_FONT_SIZE)
                .with_color(theme.ui_warning_color())
                .finish(),
        );
    }
    // Its models are not offered until a key is added.
    if endpoint.api_key.trim().is_empty() && !custom_endpoint_allows_empty_key(&endpoint.url) {
        details.add_child(
            Text::new_inline("No API key", font, CONTENT_FONT_SIZE)
                .with_color(theme.ui_warning_color())
                .finish(),
        );
    }

    let chips = super::render_model_chips(model_labels(endpoint), appearance, text_color);
    let summary = Flex::column()
        .with_spacing(8.)
        .with_child(name)
        .with_child(details.finish())
        .with_child(chips)
        .finish();

    let row = Flex::row()
        .with_main_axis_size(MainAxisSize::Max)
        .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_child(Shrinkable::new(1., summary).finish())
        .with_child(ChildView::new(edit_button).finish())
        .finish();
    Container::new(row)
        .with_uniform_padding(12.)
        .with_background(internal_colors::fg_overlay_1(theme))
        .with_border(Border::all(1.).with_border_fill(internal_colors::fg_overlay_3(theme)))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
        .finish()
}

#[cfg(test)]
#[path = "agent_models_page_tests.rs"]
mod tests;
