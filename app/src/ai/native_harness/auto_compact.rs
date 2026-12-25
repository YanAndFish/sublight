//! `/auto-compact`: a token count, kept in a global setting, at which the harness compacts a
//! conversation before 90% of the model's context window is reached.

use ai::token_count::parse_token_count;
use anyhow::Context as _;
use settings::macros::maybe_define_setting;
use settings::{Setting as _, SupportedPlatforms, SyncToCloud};
use thousands::Separable as _;
use warp_core::offline::is_offline;
use warpui::{AppContext, EntityId, ModelContext, SingletonEntity as _, View, ViewContext};

use super::context_window::auto_compact_tokens;
use super::engine::{AgentEngine, engine_for_pane};
use crate::search::slash_command_menu::StaticCommand;
use crate::search::slash_command_menu::static_commands::{
    Argument, Availability, SlashCommandKind, SlashCommandSurfaces,
};
use crate::settings::{AISettings, AISettingsChangedEvent};
use crate::view_components::DismissibleToast;
use crate::workspace::{ToastStack, WorkspaceAction};

maybe_define_setting!(AutoCompactTokens, group: AISettings, {
    type: Option<u32>,
    default: None,
    supported_platforms: SupportedPlatforms::DESKTOP,
    sync_to_cloud: SyncToCloud::Never,
    surface: settings::SettingSurfaces::GUI,
    private: false,
    toml_path: "agents.auto_compact_tokens",
    description: "The input size in tokens at which a conversation with a model endpoint is compacted, when lower than 90% of the model's context window.",
});

pub const AUTO_COMPACT: StaticCommand = StaticCommand {
    name: "/auto-compact",
    description: "Set the token count at which conversations are compacted",
    kind: SlashCommandKind::AutoCompact,
    supported_surfaces: SlashCommandSurfaces::GuiOnly {
        icon_path: "bundled/svg/collapse_content.svg",
    },
    availability: Availability::AI_ENABLED.union(Availability::NOT_CLOUD_AGENT),
    auto_enter_ai_mode: false,
    argument: Some(Argument {
        hint_text: Some("<tokens, such as 400k, or default>"),
        is_optional: true,
        should_execute_on_selection: false,
    }),
};

/// Whether [`AUTO_COMPACT`] is offered in the pane `terminal_view_id`: only while the harness, the
/// only reader of the setting, answers the pane's next prompt.
pub(crate) fn is_offered(terminal_view_id: EntityId, app: &AppContext) -> bool {
    is_offline() && engine_for_pane(Some(terminal_view_id), app) == AgentEngine::DirectModel
}

/// What [`AUTO_COMPACT`] is asked to do by its argument.
enum Request {
    /// Keep the count as it is.
    Report,
    Set(u32),
    /// Remove the count, leaving 90% of the context window as the only threshold.
    Clear,
}

impl Request {
    /// `None` for an argument that is not one of the accepted forms.
    fn parse(argument: &str) -> Option<Self> {
        match argument {
            "" => Some(Self::Report),
            argument if argument.eq_ignore_ascii_case("default") => Some(Self::Clear),
            argument => parse_token_count(argument).map(Self::Set),
        }
    }
}

/// Saves `tokens` as the count, or removes the count. Leaves the count as it is when the settings
/// file does not take the change, which [`settings::Setting::set_value`] would not say.
fn save(
    settings: &mut AISettings,
    tokens: Option<u32>,
    ctx: &mut ModelContext<AISettings>,
) -> anyhow::Result<()> {
    const NOT_WRITTEN: &str = "the settings file could not be written";
    let preferences = AutoCompactTokens::preferences_for_setting(ctx);
    let key = if preferences.is_settings_file() {
        AutoCompactTokens::toml_key()
    } else {
        AutoCompactTokens::storage_key()
    };
    let hierarchy = AutoCompactTokens::hierarchy();
    anyhow::ensure!(
        !preferences.is_write_inhibited(key, hierarchy),
        "the settings file has an error to fix first"
    );
    let Some(tokens) = tokens else {
        return settings
            .auto_compact_tokens
            .clear_value(ctx)
            .context(NOT_WRITTEN);
    };
    preferences
        .write_value_with_hierarchy(key, tokens.to_string(), hierarchy, None)
        .context(NOT_WRITTEN)?;
    settings.auto_compact_tokens.set_value(Some(tokens), ctx)
}

/// Runs [`AUTO_COMPACT`] with `argument`, and says in a toast when conversations are compacted from
/// now on, or why the count stays as it is: `argument` is not one it takes, or could not be saved.
/// Returns whether it did what `argument` asks.
pub(crate) fn run<V: View>(argument: Option<&str>, ctx: &mut ViewContext<V>) -> bool {
    let argument = argument.unwrap_or_default().trim();
    let Some(request) = Request::parse(argument) else {
        show(
            DismissibleToast::error(format!(
                "\"{argument}\" is not a token count. Use a number such as 500000, 400k or 1.5m, \
                 or default."
            )),
            ctx,
        );
        return false;
    };
    let saved = AISettings::handle(ctx).update(ctx, |settings, ctx| match request {
        Request::Report => Ok(()),
        Request::Set(tokens) => save(settings, Some(tokens), ctx),
        Request::Clear => save(settings, None, ctx),
    });
    if let Err(error) = saved {
        log::warn!("Could not save the auto-compact token count: {error:#}");
        show(
            DismissibleToast::error(format!("Could not save the token count: {error}.")),
            ctx,
        );
        return false;
    }
    show(
        DismissibleToast::default(describe(auto_compact_tokens(ctx))),
        ctx,
    );
    true
}

/// When conversations are compacted, with `tokens` as the count.
fn describe(tokens: Option<u32>) -> String {
    match tokens {
        Some(tokens) => format!(
            "Conversations are compacted when a model call's input reaches {} tokens or 90% of \
             the model's context window, whichever is lower.",
            tokens.separate_with_commas()
        ),
        None => "Conversations are compacted when a model call's input reaches 90% of the \
                 model's context window."
            .to_owned(),
    }
}

fn show<V: View>(toast: DismissibleToast<WorkspaceAction>, ctx: &mut ViewContext<V>) {
    let window_id = ctx.window_id();
    ToastStack::handle(ctx).update(ctx, |toasts, ctx| {
        toasts.add_ephemeral_toast(toast, window_id, ctx);
    });
}

#[cfg(test)]
#[path = "auto_compact_tests.rs"]
mod tests;
