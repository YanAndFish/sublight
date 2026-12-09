//! Sublight: offline, the "agent decides" read level lets the agent read and search the session's
//! workspace without asking, and asks before it reads or searches anything else.

use std::iter;
use std::path::{Component, Path, PathBuf};

use repo_metadata::repositories::DetectedRepositories;
use warp_core::offline::is_offline;
use warp_util::local_or_remote_path::LocalOrRemotePath;
use warpui::{AppContext, EntityId, ModelHandle, SingletonEntity as _};

use super::{
    BlocklistAIPermissions, FileReadPermission, FileReadPermissionAllowedReason,
    FileReadPermissionDeniedReason,
};
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::execution_profiles::ActionPermission;
use crate::ai::paths::join_paths;
use crate::terminal::ShellLaunchData;
use crate::terminal::model::session::SessionType;
use crate::terminal::model::session::active_session::ActiveSession;
use crate::workspaces::user_workspaces::TeamScope;

impl BlocklistAIPermissions {
    /// [`Self::can_read_files_with_conversation`] for a read or search in `active_session`.
    /// Offline, where the read level leaves the decision to the agent, it also asks unless every
    /// path is in the session's workspace or under a path approved earlier in the conversation
    /// (see `needs_approval`).
    pub fn can_read_files_in_session(
        &self,
        active_session: &ModelHandle<ActiveSession>,
        conversation_id: &AIConversationId,
        paths: Vec<PathBuf>,
        terminal_view_id: Option<EntityId>,
        scope: &impl TeamScope,
        ctx: &AppContext,
    ) -> FileReadPermission {
        let permission = self.can_read_files_with_conversation(
            conversation_id,
            paths.clone(),
            terminal_view_id,
            scope,
            ctx,
        );
        let left_to_the_agent = match permission {
            FileReadPermission::Allowed(FileReadPermissionAllowedReason::AgentDecided) => true,
            FileReadPermission::Allowed(FileReadPermissionAllowedReason::AlreadyReadInConvo) => {
                matches!(
                    self.get_read_files_setting(terminal_view_id, scope, ctx),
                    ActionPermission::AgentDecides | ActionPermission::Unknown
                )
            }
            FileReadPermission::Allowed(
                FileReadPermissionAllowedReason::Dispatched
                | FileReadPermissionAllowedReason::ExplicitlyAllowlisted
                | FileReadPermissionAllowedReason::AutoreadSettingEnabled
                | FileReadPermissionAllowedReason::RunToCompletion,
            )
            | FileReadPermission::Denied(
                FileReadPermissionDeniedReason::AutonomyForceDisabled
                | FileReadPermissionDeniedReason::AlwaysAskEnabled
                | FileReadPermissionDeniedReason::Inconclusive
                | FileReadPermissionDeniedReason::AgentDecided,
            ) => false,
        };
        if !is_offline() || !left_to_the_agent {
            return permission;
        }

        let session = active_session.as_ref(ctx);
        let working_directory = match session.session_type(ctx) {
            // Its paths name files on another machine, which this one cannot resolve.
            Some(SessionType::WarpifiedRemote { .. }) => None,
            Some(SessionType::Local) | None => {
                session.current_working_directory().map(PathBuf::from)
            }
        };
        let git_root = working_directory.as_ref().and_then(|dir| {
            DetectedRepositories::as_ref(ctx)
                .get_root_for_path(&LocalOrRemotePath::Local(dir.clone()))
                .and_then(|root| root.to_local_path().map(Path::to_path_buf))
        });
        let approved = self
            .temporary_file_permissions
            .get(conversation_id)
            .into_iter()
            .flatten();
        if needs_approval(
            &paths,
            working_directory.as_deref(),
            git_root.as_deref(),
            dirs::home_dir().as_deref(),
            approved,
        ) {
            FileReadPermission::Denied(FileReadPermissionDeniedReason::AgentDecided)
        } else {
            permission
        }
    }
}

/// The paths a file glob of `patterns` in `search_dir` reads: the directory, and each pattern
/// joined to it as the search joins them, so that a pattern naming a parent directory or an
/// absolute path is checked where it leads.
pub fn file_glob_paths(
    search_dir: &str,
    patterns: &[String],
    shell: Option<&ShellLaunchData>,
) -> Vec<PathBuf> {
    iter::once(search_dir.to_owned())
        .chain(
            patterns
                .iter()
                .map(|pattern| join_paths(&[search_dir, pattern], shell)),
        )
        .map(PathBuf::from)
        .collect()
}

/// Whether reading `paths` needs the user's approval. A path is read without asking when it lies
/// in the workspace (see [`workspace`]), or when it lies under an absolute path in `approved` both
/// as written and once symlinks are resolved on both. Paths are compared after resolving symlinks,
/// so a link inside the workspace that points out of it is outside. A relative path, or one with a
/// `..` component (the executors normalize those away), always asks.
fn needs_approval<'a>(
    paths: &[PathBuf],
    working_directory: Option<&Path>,
    git_root: Option<&Path>,
    home: Option<&Path>,
    approved: impl IntoIterator<Item = &'a PathBuf>,
) -> bool {
    let workspace = working_directory.and_then(|dir| workspace(dir, git_root, home?));
    let approved: Vec<&Path> = approved
        .into_iter()
        .map(PathBuf::as_path)
        .filter(|entry| entry.is_absolute())
        .collect();
    paths.iter().any(|path| {
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return true;
        }
        let resolved = resolve(path);
        let in_workspace = workspace
            .as_ref()
            .is_some_and(|root| resolved.starts_with(root));
        let under_approved = approved
            .iter()
            .any(|entry| path.starts_with(entry) && resolved.starts_with(resolve(entry)));
        !(in_workspace || under_approved)
    })
}

/// The resolved directory the agent may read without asking: the git root that contains the
/// working directory, else the working directory, skipping a candidate that is the home directory
/// or one of its ancestors. A dotfiles repository rooted at the home directory thus does not open
/// the whole home directory, and a session in the home directory asks for every read.
fn workspace(working_directory: &Path, git_root: Option<&Path>, home: &Path) -> Option<PathBuf> {
    let home = resolve(home);
    git_root
        .into_iter()
        .chain([working_directory])
        .map(resolve)
        .find(|candidate| !home.starts_with(candidate))
}

/// `path` with symlinks resolved on its longest existing ancestor and the rest appended as written,
/// or `path` itself when no ancestor resolves.
fn resolve(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let real = std::fs::canonicalize(ancestor).ok()?;
            let rest = path.strip_prefix(ancestor).ok()?;
            Some(if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(test)]
#[path = "read_scope_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "read_scope_app_tests.rs"]
mod app_tests;
