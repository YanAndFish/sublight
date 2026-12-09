//! Sublight: offline, the "agent decides" read level lets the agent read and search the session's
//! workspace without asking, and asks before it reads or searches anything else.

use std::path::{Component, Path, PathBuf};
use std::{io, iter};

use repo_metadata::repositories::DetectedRepositories;
use warp_core::offline::is_offline;
use warp_util::local_or_remote_path::LocalOrRemotePath;
use warpui::{AppContext, EntityId, ModelHandle, SingletonEntity as _};

use super::{
    BlocklistAIPermissions, FileReadPermission, FileReadPermissionAllowedReason,
    FileReadPermissionDeniedReason,
};
use crate::ai::agent::FileLocations;
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::execution_profiles::ActionPermission;
use crate::ai::paths::{host_native_absolute_path, join_paths};
use crate::terminal::ShellLaunchData;
use crate::terminal::model::session::SessionType;
use crate::terminal::model::session::active_session::ActiveSession;
use crate::workspaces::user_workspaces::TeamScope;

impl BlocklistAIPermissions {
    /// [`Self::can_read_files_with_conversation`] for a read or search in `active_session`.
    /// Offline, where the read level leaves the decision to the agent, it also asks unless every
    /// path is in the session's workspace or under a place read earlier in the conversation (see
    /// `needs_approval`). Under "always ask", a path read earlier is not asked again only while it
    /// still lies under what was read.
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
        if !is_offline() {
            return permission;
        }
        let agent_decides = match permission {
            FileReadPermission::Allowed(FileReadPermissionAllowedReason::AgentDecided) => true,
            // Upstream matches the names read earlier as written, which a link may redirect since.
            FileReadPermission::Allowed(FileReadPermissionAllowedReason::AlreadyReadInConvo) => {
                match self.get_read_files_setting(terminal_view_id, scope, ctx) {
                    ActionPermission::AgentDecides | ActionPermission::Unknown => true,
                    ActionPermission::AlwaysAsk => false,
                    ActionPermission::AlwaysAllow => return permission,
                }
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
            ) => return permission,
        };

        let session = active_session.as_ref(ctx);
        let needs_approval = if is_local(session, ctx) {
            let working_directory = session
                .current_working_directory()
                .filter(|_| agent_decides)
                .map(PathBuf::from);
            let git_root = working_directory.as_ref().and_then(|dir| {
                DetectedRepositories::as_ref(ctx)
                    .get_root_for_path(&LocalOrRemotePath::Local(dir.clone()))
                    .and_then(|root| root.to_local_path().map(Path::to_path_buf))
            });
            needs_approval(
                &paths,
                working_directory.as_deref(),
                git_root.as_deref(),
                dirs::home_dir().as_deref(),
                self.resolved_reads
                    .get(conversation_id)
                    .into_iter()
                    .flatten(),
            )
        } else {
            true
        };
        match (needs_approval, agent_decides) {
            (false, _) => permission,
            (true, true) => {
                FileReadPermission::Denied(FileReadPermissionDeniedReason::AgentDecided)
            }
            // The answer for paths never read.
            (true, false) => self.can_read_files(None, paths, terminal_view_id, scope, ctx),
        }
    }

    /// Offline, remembers where `locations`, read in `conversation_id`, resolve now: a later read is
    /// not asked again where it lies under one of them (see `needs_approval`).
    pub fn record_reads_in_session(
        &mut self,
        active_session: &ModelHandle<ActiveSession>,
        conversation_id: AIConversationId,
        locations: &[FileLocations],
        ctx: &AppContext,
    ) {
        let session = active_session.as_ref(ctx);
        if !is_offline() || !is_local(session, ctx) {
            return;
        }
        let working_directory = session.current_working_directory().cloned();
        let shell = session.shell_launch_data(ctx);
        let resolved = locations.iter().filter_map(|file| {
            placed(Path::new(&host_native_absolute_path(
                &file.name,
                &shell,
                &working_directory,
            )))
        });
        self.resolved_reads
            .entry(conversation_id)
            .or_default()
            .extend(resolved);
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

/// Whether `session`'s paths name files on this machine, where they can be placed. Those of a remote
/// session name files on another machine.
fn is_local(session: &ActiveSession, ctx: &AppContext) -> bool {
    match session.session_type(ctx) {
        Some(SessionType::Local) | None => true,
        Some(SessionType::WarpifiedRemote { .. }) => false,
    }
}

/// Whether reading `paths` needs the user's approval. A path is read without asking when it lies
/// in the workspace (see [`workspace`]), or under a place in `read_before`, where the paths read
/// earlier in the conversation resolved when they were read. A path is compared once its symlinks
/// are resolved, so a link inside the workspace that points out of it is outside. A path that
/// cannot be placed (see [`placed`]) always asks.
fn needs_approval<'a>(
    paths: &[PathBuf],
    working_directory: Option<&Path>,
    git_root: Option<&Path>,
    home: Option<&Path>,
    read_before: impl IntoIterator<Item = &'a PathBuf>,
) -> bool {
    let workspace = working_directory.and_then(|dir| workspace(dir, git_root, home?));
    let read_before: Vec<&PathBuf> = read_before.into_iter().collect();
    paths.iter().any(|path| {
        let Some(resolved) = placed(path) else {
            return true;
        };
        let in_workspace = workspace
            .as_ref()
            .is_some_and(|root| resolved.starts_with(root));
        let read_under = read_before.iter().any(|place| resolved.starts_with(place));
        !(in_workspace || read_under)
    })
}

/// Where `path` lies once its symlinks are resolved (see [`resolve`]). `None` for a relative path,
/// and for one with a `..` component, which leads elsewhere when the component before it is a
/// link.
fn placed(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    resolve(path)
}

/// The resolved directory the agent may read without asking: the git root that contains the
/// working directory, else the working directory, skipping a candidate that is the home directory
/// or one of its ancestors. A dotfiles repository rooted at the home directory thus does not open
/// the whole home directory, and a session in the home directory asks for every read.
fn workspace(working_directory: &Path, git_root: Option<&Path>, home: &Path) -> Option<PathBuf> {
    let home = resolve(home)?;
    git_root
        .into_iter()
        .chain([working_directory])
        .filter_map(resolve)
        .find(|candidate| !home.starts_with(candidate))
}

/// `path` with symlinks resolved on its longest existing ancestor and the rest appended as written.
/// `None` when no ancestor resolves, or when the first component of the rest is there all the same
/// or cannot be looked up: a dangling or looping link, or one this process may not follow, leads to
/// an unknown place.
fn resolve(path: &Path) -> Option<PathBuf> {
    let (real, rest) = path.ancestors().find_map(|ancestor| {
        Some((
            std::fs::canonicalize(ancestor).ok()?,
            path.strip_prefix(ancestor).ok()?,
        ))
    })?;
    match rest.components().next() {
        None => Some(real),
        Some(first) => match std::fs::symlink_metadata(real.join(first)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(real.join(rest)),
            Ok(_) | Err(_) => None,
        },
    }
}

#[cfg(test)]
#[path = "read_scope_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "read_scope_app_tests.rs"]
mod app_tests;
