//! Sublight: offline, under the "agent decides" and "always ask" read levels, the agent reads and
//! searches without asking only where each path resolves into the directory allowlist, into the
//! session's workspace under "agent decides", or to a file read earlier in the conversation, and
//! asks before it reads or searches anything else.

use std::collections::HashSet;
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
    /// Offline, a read that upstream lets run without asking because of the "agent decides" level,
    /// the allowlist, or an earlier read runs only while every path lies under a root (see `roots`)
    /// or is a file read earlier in the conversation (see `needs_approval`); under "always allow"
    /// nothing changes. The roots are the directory allowlist and, under "agent decides", the
    /// session's workspace. A remote session's paths cannot be placed on this machine, so each of
    /// them asks.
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
        if !is_offline() || paths.is_empty() {
            return permission;
        }
        let agent_decides = match permission {
            FileReadPermission::Allowed(FileReadPermissionAllowedReason::AgentDecided) => true,
            // Upstream matches the names read earlier and the allowlist as written, where a link or
            // a `..` component may lead elsewhere.
            FileReadPermission::Allowed(
                FileReadPermissionAllowedReason::AlreadyReadInConvo
                | FileReadPermissionAllowedReason::ExplicitlyAllowlisted,
            ) => match self.get_read_files_setting(terminal_view_id, scope, ctx) {
                ActionPermission::AgentDecides | ActionPermission::Unknown => true,
                ActionPermission::AlwaysAsk => false,
                ActionPermission::AlwaysAllow => return permission,
            },
            FileReadPermission::Allowed(
                FileReadPermissionAllowedReason::Dispatched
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
            let roots = roots(
                working_directory.as_deref(),
                git_root.as_deref(),
                dirs::home_dir().as_deref(),
                &self.get_read_files_allowlist(terminal_view_id, scope, ctx),
            );
            needs_approval(&paths, &roots, self.resolved_reads.get(conversation_id))
        } else {
            true
        };
        match (needs_approval, agent_decides) {
            (false, _) => permission,
            (true, true) => {
                FileReadPermission::Denied(FileReadPermissionDeniedReason::AgentDecided)
            }
            (true, false) => {
                FileReadPermission::Denied(FileReadPermissionDeniedReason::AlwaysAskEnabled)
            }
        }
    }

    /// Offline, remembers where those of `locations`, read in `conversation_id`, that are files
    /// resolve now: a later read of the same file is not asked again (see `needs_approval`). A
    /// directory is not remembered, so approving a read of one does not open what lies under it.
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
        let resolved = locations
            .iter()
            .filter_map(|file| {
                placed(Path::new(&host_native_absolute_path(
                    &file.name,
                    &shell,
                    &working_directory,
                )))
            })
            .filter(|place| place.is_file());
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

/// The resolved directories read without asking: the workspace (see [`workspace`]), and where the
/// entries of `allowlist` lead (see [`allowlisted`]).
fn roots(
    working_directory: Option<&Path>,
    git_root: Option<&Path>,
    home: Option<&Path>,
    allowlist: &[PathBuf],
) -> Vec<PathBuf> {
    let home = home.and_then(resolve);
    working_directory
        .and_then(|dir| workspace(dir, git_root, home.as_deref()?))
        .into_iter()
        .chain(
            allowlist
                .iter()
                .filter_map(|entry| allowlisted(entry, home.as_deref())),
        )
        .collect()
}

/// The existing directory that allowlist `entry` leads to once placed (see [`placed`]), so an entry
/// that is a link counts as where it leads. An entry is looked up at each read, and a link in it
/// may have been pointed elsewhere since the user listed it: an entry that leads to the resolved
/// `home` directory or one of its ancestors counts only when it names that place as written, and
/// without a home directory every entry must.
fn allowlisted(entry: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let place = placed(entry).filter(|place| place.is_dir())?;
    let covers_home = home.is_none_or(|home| home.starts_with(&place));
    (!covers_home || place == entry).then_some(place)
}

/// Whether reading `paths` needs the user's approval. A path is read without asking when it lies
/// under one of `roots`, or is one of `read_before`, where the files read earlier in the
/// conversation resolved when they were read, while it is still a regular file: a directory put in
/// its place would open what lies under it to a search. A path is compared once its symlinks are
/// resolved, so a link under a root that points out of it is outside. A path that cannot be placed
/// (see [`placed`]) always asks.
fn needs_approval(
    paths: &[PathBuf],
    roots: &[PathBuf],
    read_before: Option<&HashSet<PathBuf>>,
) -> bool {
    paths.iter().any(|path| {
        let Some(resolved) = placed(path) else {
            return true;
        };
        let under_root = roots.iter().any(|root| resolved.starts_with(root));
        let read = read_before.is_some_and(|reads| reads.contains(&resolved)) && resolved.is_file();
        !(under_root || read)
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
/// working directory, else the working directory, skipping a candidate that is the resolved `home`
/// directory or one of its ancestors. A dotfiles repository rooted at the home directory thus does
/// not open the whole home directory, and a session in the home directory asks for every read.
fn workspace(working_directory: &Path, git_root: Option<&Path>, home: &Path) -> Option<PathBuf> {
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
