use chrono::NaiveDate;
use settings::macros::define_settings_group;
use settings::{SupportedPlatforms, SyncToCloud};

define_settings_group!(UpdateSettings, settings: [
    check_automatically: CheckForUpdatesAutomatically {
        type: bool,
        default: true,
        supported_platforms: SupportedPlatforms::ALL,
        sync_to_cloud: SyncToCloud::Never,
        surface: settings::SettingSurfaces::GUI,
        private: false,
        toml_path: "updates.check_automatically",
        description: "Whether the app asks GitHub once a day whether a newer version exists.",
    },
    // In UTC, so that travelling across time zones cannot bring a day back.
    last_automatic_check: LastAutomaticUpdateCheck {
        type: Option<NaiveDate>,
        default: None,
        supported_platforms: SupportedPlatforms::ALL,
        sync_to_cloud: SyncToCloud::Never,
        surface: settings::SettingSurfaces::GUI,
        private: true,
    },
]);
