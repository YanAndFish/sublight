//! Sublight's offline mode: the build talks to no Warp-operated service.
//!
//! Server URLs point at the loopback discard port so that any request that slips past the
//! runtime gates fails immediately without leaving the machine.
//!
//! The build still sends one request on its own initiative, the update check, which goes to GitHub.
//! [`update_check_url`] is its allowance.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use warp_features::FeatureFlag;

use crate::brand;
use crate::channel::{OzConfig, WarpServerConfig};

const OFFLINE_HTTP_URL: &str = "http://127.0.0.1:9";
const OFFLINE_WS_URL: &str = "ws://127.0.0.1:9/graphql/v2";

static OFFLINE: AtomicBool = AtomicBool::new(false);

/// Features that require Warp's servers, are tied to a Warp account, route model-provider
/// credentials through the app, or belong to Warp's own agent rather than the local one.
pub const DISABLED_FEATURES: &[FeatureFlag] = &[
    // Updates, changelog and crash reporting are served by Warp.
    FeatureFlag::Autoupdate,
    FeatureFlag::AutoupdateUIRevamp,
    FeatureFlag::Changelog,
    FeatureFlag::OzChangelogUpdates,
    FeatureFlag::CrashReporting,
    FeatureFlag::CocoaSentry,
    FeatureFlag::LogExpensiveFramesInSentry,
    // Accounts and the onboarding flow built around them.
    FeatureFlag::ForceLogin,
    FeatureFlag::AccountFirstOnboarding,
    FeatureFlag::AgentOnboarding,
    FeatureFlag::HOAOnboardingFlow,
    FeatureFlag::AIGeneratedOnboardingSuggestions,
    // Session sharing.
    FeatureFlag::CreatingSharedSessions,
    FeatureFlag::ViewingSharedSessions,
    FeatureFlag::AgentSharedSessions,
    FeatureFlag::SessionSharingAcls,
    FeatureFlag::SharedSessionWriteToLongRunningCommands,
    FeatureFlag::HOARemoteControl,
    FeatureFlag::SharedBlockTitleGeneration,
    // Drive, cloud objects and teams.
    FeatureFlag::CloudObjects,
    FeatureFlag::SharedWithMe,
    FeatureFlag::FetchGenericStringObjects,
    FeatureFlag::MultiWorkspace,
    FeatureFlag::WarpPacks,
    FeatureFlag::DriveObjectsAsContext,
    // Billing and plans.
    FeatureFlag::UsageBasedPricing,
    FeatureFlag::BillingAndUsagePageV2,
    FeatureFlag::CreditEquivalentBillingUsage,
    FeatureFlag::BuildPlanAutoReloadBannerToggle,
    FeatureFlag::BuildPlanAutoReloadPostPurchaseModal,
    FeatureFlag::SoloUserByok,
    FeatureFlag::ChatGPTSubscription,
    FeatureFlag::SuperGrok,
    // Cloud agents and the platform around them.
    FeatureFlag::CloudMode,
    FeatureFlag::CloudModeFromLocalSession,
    FeatureFlag::CloudModeHostSelector,
    FeatureFlag::CloudModeImageContext,
    FeatureFlag::CloudModeSetupV2,
    FeatureFlag::CloudModeInputV2,
    FeatureFlag::CloudEnvironments,
    FeatureFlag::CreateEnvironmentSlashCommand,
    FeatureFlag::CloudRunners,
    FeatureFlag::CloudAgentRunners,
    FeatureFlag::CloudAgentExecutionConfig,
    FeatureFlag::CloudAgentShellRespawn,
    FeatureFlag::CloudConversations,
    FeatureFlag::AmbientAgentsCommandLine,
    FeatureFlag::AmbientAgentsImageUpload,
    FeatureFlag::AmbientAgentsRTC,
    FeatureFlag::ScheduledAmbientAgents,
    FeatureFlag::OzHandoff,
    FeatureFlag::HandoffCloudCloud,
    FeatureFlag::HandoffLocalCloud,
    FeatureFlag::PeriodicHandoffCheckpoints,
    FeatureFlag::AgentManagementView,
    FeatureFlag::AgentManagementDetailsView,
    FeatureFlag::ConversationApi,
    FeatureFlag::NamedAgents,
    FeatureFlag::TeamApiKeys,
    FeatureFlag::APIKeyManagement,
    FeatureFlag::WarpManagedSecrets,
    FeatureFlag::OzPlatformSkills,
    FeatureFlag::OzIdentityFederation,
    FeatureFlag::SyncAmbientPlans,
    FeatureFlag::CwdScopedCloudSkills,
    FeatureFlag::ProviderCommand,
    FeatureFlag::IntegrationCommand,
    FeatureFlag::ArtifactCommand,
    FeatureFlag::OzLaunchModal,
    FeatureFlag::OpenWarpLaunchModal,
    FeatureFlag::OrchestrationLaunchModal,
    FeatureFlag::AgentCliLaunchModal,
    // Codebase embeddings are computed and searched server-side.
    FeatureFlag::FullSourceCodeEmbedding,
    FeatureFlag::RemoteCodebaseIndexing,
    FeatureFlag::CodebaseIndexPersistence,
    FeatureFlag::CodebaseIndexSpeedbump,
    FeatureFlag::CrossRepoContext,
    // Warp-hosted MCP servers. The local MCP client stays enabled.
    FeatureFlag::FactoryMcp,
    FeatureFlag::PreviewUrlsMcp,
    FeatureFlag::ManagedMcpCredentialRefresh,
    // Downloads its remote helper binary from Warp's servers.
    FeatureFlag::SshRemoteServer,
    // Parts of Warp's own agent that the local agent does not have: its tips, rewinding its
    // checkpoints, and auto-approving its commands or bringing that back with a restored
    // conversation.
    FeatureFlag::AgentTips,
    FeatureFlag::RevertToCheckpoints,
    FeatureFlag::FastForwardAutoexecuteButton,
    FeatureFlag::RememberFastForwardState,
    // Adding execution profiles: no pane can choose one offline, so only the default one is read.
    FeatureFlag::MultiProfile,
    // Computer use on this machine: neither engine is handed the tool, so its profile rows would
    // configure nothing.
    FeatureFlag::LocalComputerUse,
    // The MCP server that would hand it to an agent, started by a hidden subcommand.
    FeatureFlag::ComputerUseMcp,
    // Model routers pick the model on Warp's servers; the harness calls one endpoint directly.
    FeatureFlag::CustomModelRouters,
    // Offers a Warp-branded plugin for OpenCode.
    FeatureFlag::OpenCodeNotifications,
    // Announces that Warp collects AI analytics.
    FeatureFlag::GlobalAIAnalyticsBanner,
    // A server experiment that overrides the user's choice not to send telemetry.
    // `GlobalAIAnalyticsCollection` is not listed: it also decides how much of a command's output
    // the command corrections get to read.
    FeatureFlag::AgentModeAnalytics,
    // Debug-only telemetry sinks.
    FeatureFlag::WithSandboxTelemetry,
];

/// Switches the process into offline mode and force-disables [`DISABLED_FEATURES`].
pub fn enable() {
    OFFLINE.store(true, Ordering::Relaxed);
    FeatureFlag::force_disable(DISABLED_FEATURES);
}

/// Whether this build runs without any Warp-operated service.
pub fn is_offline() -> bool {
    #[cfg(any(test, feature = "test-util"))]
    if let Some(overridden) = test_override::get() {
        return overridden;
    }
    OFFLINE.load(Ordering::Relaxed)
}

/// The macOS app group container to keep state in: what `lookup` finds, or `None` offline.
///
/// The app group is the upstream vendor's, and this build holds no entitlement for it. Offline,
/// `lookup` does not run, because finding out whether the container is usable creates a file in it.
pub fn app_group_container(lookup: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    if is_offline() { None } else { lookup() }
}

/// The one address the build contacts on its own initiative: GitHub's record of the latest release.
/// No Warp-operated service is involved, and the check only reads.
///
/// `None` online, where upstream's updater does this job. Code that checks for updates takes the
/// address from here and nowhere else, so returning `None` takes the whole feature away.
pub fn update_check_url() -> Option<&'static str> {
    is_offline().then_some(brand::LATEST_RELEASE_API_URL)
}

/// Overrides [`is_offline`] and the forced-off state of [`DISABLED_FEATURES`] on the current thread
/// until the returned guard is dropped. Like [`FeatureFlag::override_enabled`], it does not reach
/// other threads.
#[cfg(any(test, feature = "test-util"))]
pub fn override_offline(offline: bool) -> test_override::OfflineOverrideGuard {
    test_override::set(offline)
}

/// Does what [`override_offline`] does on the current thread, and overrides [`is_offline`] on every
/// other thread that has no override of its own, until the returned guard is dropped. On those
/// other threads [`DISABLED_FEATURES`] keep their state. For tests of code that checks the mode on
/// a background thread. Other tests that share the process see the override too, so it suits only
/// test runners that run each test in a process of its own.
#[cfg(any(test, feature = "test-util"))]
pub fn override_offline_on_all_threads(offline: bool) -> test_override::AllThreadsOverrideGuard {
    test_override::set_on_all_threads(offline)
}

#[cfg(any(test, feature = "test-util"))]
pub mod test_override {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU8, Ordering};

    use warp_features::{FeatureFlag, ForceDisableOverrideGuard};

    use super::DISABLED_FEATURES;

    thread_local! {
        static OVERRIDE: Cell<Option<bool>> = const { Cell::new(None) };
    }

    const NOT_OVERRIDDEN: u8 = 0;
    const ONLINE: u8 = 1;
    const OFFLINE: u8 = 2;

    /// The override of the threads without one of their own.
    static ALL_THREADS: AtomicU8 = AtomicU8::new(NOT_OVERRIDDEN);

    pub(super) fn get() -> Option<bool> {
        OVERRIDE
            .get()
            .or(match ALL_THREADS.load(Ordering::Relaxed) {
                ONLINE => Some(false),
                OFFLINE => Some(true),
                _ => None,
            })
    }

    pub(super) fn set_on_all_threads(offline: bool) -> AllThreadsOverrideGuard {
        let state = if offline { OFFLINE } else { ONLINE };
        AllThreadsOverrideGuard {
            previous: ALL_THREADS.swap(state, Ordering::Relaxed),
            _current_thread: set(offline),
        }
    }

    /// Restores the previous override of every thread when dropped.
    #[must_use]
    pub struct AllThreadsOverrideGuard {
        previous: u8,
        _current_thread: OfflineOverrideGuard,
    }

    impl Drop for AllThreadsOverrideGuard {
        fn drop(&mut self) {
            ALL_THREADS.store(self.previous, Ordering::Relaxed);
        }
    }

    pub(super) fn set(offline: bool) -> OfflineOverrideGuard {
        let flags = FeatureFlag::override_force_disable(DISABLED_FEATURES, offline);
        let previous = OVERRIDE.replace(Some(offline));
        OfflineOverrideGuard {
            previous,
            _flags: flags,
        }
    }

    /// Restores the previous override when dropped.
    #[must_use]
    pub struct OfflineOverrideGuard {
        previous: Option<bool>,
        _flags: ForceDisableOverrideGuard,
    }

    impl Drop for OfflineOverrideGuard {
        fn drop(&mut self) {
            OVERRIDE.set(self.previous);
        }
    }
}

impl WarpServerConfig {
    pub fn offline() -> Self {
        Self {
            server_root_url: OFFLINE_HTTP_URL.into(),
            prewarmed_sandbox_control_url: None,
            rtc_server_url: OFFLINE_WS_URL.into(),
            session_sharing_server_url: None,
            firebase_auth_api_key: "".into(),
            iap_config: None,
        }
    }
}

impl OzConfig {
    pub fn offline() -> Self {
        Self {
            oz_root_url: OFFLINE_HTTP_URL.into(),
            workload_audience_url: None,
        }
    }
}

#[cfg(test)]
#[path = "offline_tests.rs"]
mod tests;
