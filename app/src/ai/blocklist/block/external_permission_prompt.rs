//! The inline confirmation for a permission request of an agent that runs its own tool calls.
//! Choosing an option only answers the agent; nothing runs here.

use similar::{ChangeTag, TextDiff};
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::color::internal_colors;
use warp_util::path::user_friendly_path;
use warpui::elements::{
    Border, Container, CornerRadius, CrossAxisAlignment, Empty, Flex, MainAxisSize,
    MouseStateHandle, ParentElement, Radius, Shrinkable, Text,
};
use warpui::keymap::FixedBinding;
use warpui::ui_components::components::UiComponent;
use warpui::{
    AppContext, Element, Entity, ModelHandle, SingletonEntity, TypedActionView, View, ViewContext,
    ViewHandle,
};

use super::numbered_button::{build_numbered_button, build_text_button_content};
use super::view_impl::{CONTENT_HORIZONTAL_PADDING, CONTENT_ITEM_VERTICAL_MARGIN};
use super::{AIBlock, AIBlockEvent};
use crate::ai::agent::AIAgentExchangeId;
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::agent::icons::yellow_stop_icon;
use crate::ai::agent_sdk::driver::harness::acp::local::{
    FileEdit, PermissionChoiceKind, PermissionPrompt, PermissionSubject,
};
use crate::ai::blocklist::BlocklistAIController;
use crate::ai::blocklist::external_permission::{
    ExternalPermissionEvent, ExternalPermissionRequests, PermissionRequestId,
};
use crate::ai::blocklist::inline_action::inline_action_header::{
    HeaderConfig, INLINE_ACTION_HORIZONTAL_PADDING,
};
use crate::code::editor::{add_color, remove_color};

const ASKING: &str = "ExternalPermissionAsking";
const MARGIN_BETWEEN_OPTIONS: f32 = 4.;

pub fn init(ctx: &mut AppContext) {
    use warpui::keymap::macros::*;

    for number in 1..=9 {
        ctx.register_fixed_bindings([FixedBinding::new(
            format!("{number}"),
            ExternalPermissionPromptAction::Choose(number - 1),
            id!(ExternalPermissionPrompt::ui_name()) & id!(ASKING),
        )]);
    }
    ctx.register_fixed_bindings([
        FixedBinding::new(
            "enter",
            ExternalPermissionPromptAction::AllowOnce,
            id!(ExternalPermissionPrompt::ui_name()) & id!(ASKING),
        ),
        FixedBinding::new(
            "numpadenter",
            ExternalPermissionPromptAction::AllowOnce,
            id!(ExternalPermissionPrompt::ui_name()) & id!(ASKING),
        ),
        FixedBinding::new(
            "ctrl-c",
            ExternalPermissionPromptAction::RejectOnce,
            id!(ExternalPermissionPrompt::ui_name()) & id!(ASKING),
        ),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalPermissionPromptAction {
    /// Answers with the option at this position.
    Choose(usize),
    /// Answers with the first allow-once option, if there is one. A single key never makes a
    /// standing decision.
    AllowOnce,
    /// Answers with the first reject-once option, or `cancelled` when there is none.
    RejectOnce,
}

pub enum ExternalPermissionPromptEvent {
    /// A request came on screen here.
    Asked,
    /// The prompt had focus and its conversation has nothing left to ask.
    Finished,
}

/// Shows its conversation's current permission request when the request arrived in this block's
/// exchange.
pub struct ExternalPermissionPrompt {
    requests: ModelHandle<ExternalPermissionRequests>,
    conversation_id: AIConversationId,
    exchange_id: AIAgentExchangeId,
    asking: Option<Asking>,
}

/// The request on screen.
struct Asking {
    id: PermissionRequestId,
    option_mouse_states: Vec<MouseStateHandle>,
    /// The line counts of the request's edits, in order. Diffing whole files is too slow to redo
    /// on every render.
    edit_line_counts: Vec<LineCounts>,
}

impl Asking {
    fn new(id: PermissionRequestId, prompt: &PermissionPrompt) -> Self {
        let edit_line_counts = match &prompt.subject {
            PermissionSubject::Edits(edits) => edits.iter().map(LineCounts::of).collect(),
            PermissionSubject::Command(_) | PermissionSubject::Other => Vec::new(),
        };
        Self {
            id,
            option_mouse_states: prompt
                .options
                .iter()
                .map(|_| MouseStateHandle::default())
                .collect(),
            edit_line_counts,
        }
    }
}

impl ExternalPermissionPrompt {
    pub fn new(
        controller: &ModelHandle<BlocklistAIController>,
        conversation_id: AIConversationId,
        exchange_id: AIAgentExchangeId,
        ctx: &mut ViewContext<Self>,
    ) -> Self {
        let requests = controller
            .as_ref(ctx)
            .external_permission_requests()
            .clone();
        ctx.subscribe_to_model(&requests, |me, _, event, ctx| match event {
            ExternalPermissionEvent::Changed(conversation_id) => {
                if *conversation_id == me.conversation_id {
                    me.update_asking(ctx);
                }
            }
        });
        // The block can be created after its exchange became the one showing the requests.
        let mut me = Self {
            requests,
            conversation_id,
            exchange_id,
            asking: None,
        };
        me.update_asking(ctx);
        me
    }

    pub fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    fn update_asking(&mut self, ctx: &mut ViewContext<Self>) {
        let current = self.requests.as_ref(ctx).current(self.conversation_id);
        let has_requests = current.is_some();
        let shown = self.asking.as_ref().map(|asking| asking.id);
        match current.filter(|request| request.exchange_id == self.exchange_id) {
            Some(request) if shown == Some(request.id) => {}
            Some(request) => {
                self.asking = Some(Asking::new(request.id, request.prompt));
                ctx.emit(ExternalPermissionPromptEvent::Asked);
            }
            // Requests that moved to a later block are focused there instead.
            None => {
                if self.asking.take().is_some() && !has_requests && ctx.is_self_focused() {
                    ctx.emit(ExternalPermissionPromptEvent::Finished);
                }
            }
        }
        ctx.notify();
    }

    fn answer(&mut self, action: ExternalPermissionPromptAction, ctx: &mut ViewContext<Self>) {
        let Some(asking) = &self.asking else {
            return;
        };
        let id = asking.id;
        let conversation_id = self.conversation_id;
        self.requests.update(ctx, |requests, ctx| {
            let Some(request) = requests
                .current(conversation_id)
                .filter(|request| request.id == id)
            else {
                return;
            };
            let option_id = match chosen_option(request.prompt, action) {
                Choice::Option(option_id) => Some(option_id),
                Choice::Cancel => None,
                Choice::Nothing => return,
            };
            requests.answer(conversation_id, id, option_id, ctx);
        });
    }

    fn render_subject(
        &self,
        asking: &Asking,
        prompt: &PermissionPrompt,
        ctx: &AppContext,
    ) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(ctx);
        let theme = appearance.theme();
        let mut column = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let text = PromptText::of(prompt);
        if let Some(detail) = text.detail {
            column.add_child(
                Container::new(
                    Text::new(
                        detail,
                        appearance.ui_font_family(),
                        appearance.ui_font_size(),
                    )
                    .soft_wrap(true)
                    .with_color(internal_colors::neutral_6(theme))
                    .finish(),
                )
                .with_margin_bottom(8.)
                .finish(),
            );
        }
        match &prompt.subject {
            PermissionSubject::Command(command) => column.add_child(
                Container::new(
                    Text::new(
                        command.clone(),
                        appearance.monospace_font_family(),
                        appearance.monospace_font_size(),
                    )
                    .soft_wrap(true)
                    .with_selectable(true)
                    .with_color(theme.foreground().into())
                    .finish(),
                )
                .with_uniform_padding(8.)
                .with_background(theme.surface_1())
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
                .finish(),
            ),
            PermissionSubject::Edits(edits) => {
                let home = dirs::home_dir();
                let home = home.as_deref().and_then(|home| home.to_str());
                for (edit, line_counts) in edits.iter().zip(&asking.edit_line_counts) {
                    column.add_child(render_edit(edit, *line_counts, home, appearance));
                }
            }
            PermissionSubject::Other => {}
        }
        column.finish()
    }

    fn render_options(
        &self,
        asking: &Asking,
        prompt: &PermissionPrompt,
        ctx: &AppContext,
    ) -> Box<dyn Element> {
        let mut options = Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        let count = prompt.options.len();
        for (index, (choice, mouse_state)) in prompt
            .options
            .iter()
            .zip(&asking.option_mouse_states)
            .enumerate()
        {
            let button = build_numbered_button(
                index + 1,
                build_text_button_content(&choice.label, false, false, ctx),
                false,
                false,
                mouse_state,
                ctx,
            )
            .build()
            .on_click(move |ctx, _, _| {
                ctx.dispatch_typed_action(ExternalPermissionPromptAction::Choose(index));
            })
            .finish();
            let margin_bottom = if index + 1 == count {
                0.
            } else {
                MARGIN_BETWEEN_OPTIONS
            };
            options.add_child(
                Container::new(button)
                    .with_margin_bottom(margin_bottom)
                    .finish(),
            );
        }
        options.finish()
    }
}

fn render_edit(
    edit: &FileEdit,
    line_counts: LineCounts,
    home: Option<&str>,
    appearance: &Appearance,
) -> Box<dyn Element> {
    let theme = appearance.theme();
    let font_size = appearance.monospace_font_size();
    let mut row = Flex::row().with_cross_axis_alignment(CrossAxisAlignment::Center);
    row.add_child(
        Shrinkable::new(
            1.,
            Text::new(
                user_friendly_path(&edit.path, home).into_owned(),
                appearance.monospace_font_family(),
                font_size,
            )
            .with_color(theme.foreground().into())
            .finish(),
        )
        .finish(),
    );
    for (count, sign, color) in [
        (line_counts.added, '+', add_color(appearance)),
        (line_counts.removed, '-', remove_color(appearance)),
    ] {
        if count > 0 {
            row.add_child(
                Container::new(
                    Text::new_inline(
                        format!("{sign}{count}"),
                        appearance.ui_font_family(),
                        font_size,
                    )
                    .with_color(color)
                    .finish(),
                )
                .with_margin_left(8.)
                .finish(),
            );
        }
    }
    Container::new(row.finish())
        .with_margin_bottom(MARGIN_BETWEEN_OPTIONS)
        .finish()
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct LineCounts {
    added: usize,
    removed: usize,
}

impl LineCounts {
    fn of(edit: &FileEdit) -> Self {
        let diff = TextDiff::from_lines(edit.old_text.as_deref().unwrap_or(""), &edit.new_text);
        diff.iter_all_changes()
            .fold(Self::default(), |counts, change| match change.tag() {
                ChangeTag::Insert => Self {
                    added: counts.added + 1,
                    ..counts
                },
                ChangeTag::Delete => Self {
                    removed: counts.removed + 1,
                    ..counts
                },
                ChangeTag::Equal => counts,
            })
    }
}

/// The wording of a prompt.
#[derive(Debug, PartialEq, Eq)]
struct PromptText {
    question: String,
    /// The request's own title, where it adds to what the prompt shows.
    detail: Option<String>,
}

impl PromptText {
    fn of(prompt: &PermissionPrompt) -> Self {
        let title = prompt.title.trim();
        let (question, is_title_shown) = match &prompt.subject {
            PermissionSubject::Command(command) => (
                "OK to run this command?".to_owned(),
                title == command.trim(),
            ),
            PermissionSubject::Edits(edits) => (
                match edits.len() {
                    1 => "OK to make this edit?".to_owned(),
                    count => format!("OK to edit {count} files?"),
                },
                edits.iter().any(|edit| edit.path.ends_with(title)),
            ),
            PermissionSubject::Other => ("OK to continue?".to_owned(), false),
        };
        Self {
            question,
            detail: (!title.is_empty() && !is_title_shown).then(|| title.to_owned()),
        }
    }
}

enum Choice {
    Option(String),
    Cancel,
    Nothing,
}

fn chosen_option(prompt: &PermissionPrompt, action: ExternalPermissionPromptAction) -> Choice {
    let first_of_kind = |kind| {
        prompt
            .options
            .iter()
            .find(|choice| choice.kind == kind)
            .map(|choice| choice.id.clone())
    };
    match action {
        ExternalPermissionPromptAction::Choose(index) => prompt
            .options
            .get(index)
            .map_or(Choice::Nothing, |choice| Choice::Option(choice.id.clone())),
        ExternalPermissionPromptAction::AllowOnce => {
            first_of_kind(PermissionChoiceKind::AllowOnce).map_or(Choice::Nothing, Choice::Option)
        }
        ExternalPermissionPromptAction::RejectOnce => {
            first_of_kind(PermissionChoiceKind::RejectOnce).map_or(Choice::Cancel, Choice::Option)
        }
    }
}

impl AIBlock {
    pub(super) fn on_external_permission_prompt(
        &mut self,
        prompt: ViewHandle<ExternalPermissionPrompt>,
        event: &ExternalPermissionPromptEvent,
        ctx: &mut ViewContext<Self>,
    ) {
        match event {
            // Like the agent's other confirmations, but never taking focus from another pane.
            ExternalPermissionPromptEvent::Asked => {
                let is_pane_focused = self
                    .terminal_view_handle
                    .upgrade(ctx)
                    .is_some_and(|terminal| terminal.is_self_or_child_focused(ctx));
                if is_pane_focused && !self.is_hidden(ctx) {
                    ctx.focus(&prompt);
                }
            }
            ExternalPermissionPromptEvent::Finished => ctx.emit(AIBlockEvent::FocusTerminal),
        }
    }
}

impl Entity for ExternalPermissionPrompt {
    type Event = ExternalPermissionPromptEvent;
}

impl View for ExternalPermissionPrompt {
    fn ui_name() -> &'static str {
        "ExternalPermissionPrompt"
    }

    fn render(&self, ctx: &AppContext) -> Box<dyn Element> {
        let Some((asking, request)) = self.asking.as_ref().and_then(|asking| {
            let request = self
                .requests
                .as_ref(ctx)
                .current(self.conversation_id)
                .filter(|request| request.id == asking.id)?;
            Some((asking, request))
        }) else {
            return Empty::new().finish();
        };
        let appearance = Appearance::as_ref(ctx);
        let theme = appearance.theme();
        let prompt = request.prompt;

        let mut body = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        body.add_child(
            Container::new(self.render_subject(asking, prompt, ctx))
                .with_margin_bottom(12.)
                .finish(),
        );
        body.add_child(self.render_options(asking, prompt, ctx));

        let mut card = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        card.add_child(
            HeaderConfig::new(PromptText::of(prompt).question, ctx)
                .with_icon(yellow_stop_icon(appearance))
                .with_soft_wrap_title()
                .with_corner_radius_override(CornerRadius::with_top(Radius::Pixels(8.)))
                .render_header(ctx, None),
        );
        card.add_child(
            Container::new(body.finish())
                .with_horizontal_padding(INLINE_ACTION_HORIZONTAL_PADDING)
                .with_vertical_padding(12.)
                .finish(),
        );

        Container::new(card.finish())
            .with_margin_left(CONTENT_HORIZONTAL_PADDING)
            .with_margin_right(CONTENT_HORIZONTAL_PADDING)
            .with_margin_bottom(CONTENT_ITEM_VERTICAL_MARGIN)
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(8.)))
            .with_background_color(theme.background().into_solid())
            .with_border(Border::all(1.).with_border_fill(internal_colors::neutral_4(theme)))
            .finish()
    }

    fn keymap_context(&self, _: &AppContext) -> warpui::keymap::Context {
        let mut context = Self::default_keymap_context();
        if self.asking.is_some() {
            context.set.insert(ASKING);
        }
        context
    }
}

impl TypedActionView for ExternalPermissionPrompt {
    type Action = ExternalPermissionPromptAction;

    fn handle_action(
        &mut self,
        action: &ExternalPermissionPromptAction,
        ctx: &mut ViewContext<Self>,
    ) {
        self.answer(*action, ctx);
    }
}

#[cfg(test)]
#[path = "external_permission_prompt_tests.rs"]
mod tests;
