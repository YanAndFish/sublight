//! The link between a conversation and the agent session that ran its turns, kept across runs of
//! the app so that a later agent process continues the session instead of starting over.
//!
//! What a new process can do with a link depends only on what the agent announces at
//! `initialize`: reopening needs `session/resume` or `session/load`, and telling whether the
//! session changed since the conversation's last turn here needs `session/list`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use warp_core::brand::PRODUCT_NAME;

use super::super::connection::AcpConnection;
use crate::ai::agent::conversation::AIConversationId;

const METHOD_SESSION_LIST: &str = "session/list";

/// How many pages of `session/list` are read looking for a session.
const MAX_LIST_PAGES: usize = 20;

/// A kind of local agent, named the same in every run of the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(in crate::ai) struct AgentKind(Cow<'static, str>);

impl AgentKind {
    pub const OPENCODE: Self = Self(Cow::Borrowed("opencode"));

    #[cfg(test)]
    pub const fn named(name: &'static str) -> Self {
        Self(Cow::Borrowed(name))
    }
}

/// The agent session a conversation's turns ran in. Only the kind of agent that opened the
/// session is offered it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::ai) struct SessionLink {
    pub agent: AgentKind,
    pub session_id: String,
    /// The directory the session was opened in, which the agent keeps its sessions under.
    pub cwd: PathBuf,
    /// When the agent last updated the session, as it listed it after the conversation's latest
    /// turn here. `None` when the agent does not list its sessions, or before a turn has ended.
    pub updated_at: Option<String>,
    /// Whether a turn of this app started in the session and no listing followed it. That turn
    /// may have changed the session after `updated_at` was read, so a different time no longer
    /// means something else did.
    #[serde(default)]
    pub turn_open: bool,
}

impl SessionLink {
    /// The link while a turn of this app may be changing the session.
    pub fn with_turn_open(self) -> Self {
        Self {
            turn_open: true,
            ..self
        }
    }
}

/// Numbers the turns of this app that ended in a session, so that a listing of the session can be
/// matched to the latest of them.
#[derive(Debug, Default)]
pub(in crate::ai) struct EndedTurns(u64);

impl EndedTurns {
    /// Counts a turn that ended. Returns its number.
    pub fn count(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }

    /// `link` as the agent listed it once the turn numbered `after_turn` had ended. A turn that
    /// ended since, or one running now, may have changed the session after the listing, so only
    /// a listing that follows the latest turn, with none running, closes the turn.
    pub fn listed(&self, link: SessionLink, after_turn: u64, turn_running: bool) -> SessionLink {
        SessionLink {
            turn_open: turn_running || after_turn != self.0,
            ..link
        }
    }
}

/// What became of a conversation's link when an agent process took the conversation on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ai) enum AttachOutcome {
    /// The agent continued the session.
    Resumed(SessionChange),
    /// The agent opened a new session, which has none of the conversation's earlier turns.
    Fresh(FreshReason),
}

/// Whether a resumed session was updated after the conversation's latest turn here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ai) enum SessionChange {
    Unchanged,
    /// By something other than this app: what changed is not known.
    ChangedOutside,
    /// The agent offers no way to tell.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ai) enum FreshReason {
    NoLink,
    /// The session belongs to another kind of agent.
    OtherAgent,
    /// The agent now runs in another directory than the session's.
    OtherDirectory,
    /// The agent announces no way to reopen a session.
    CannotReopen,
    /// The agent no longer lists the session.
    Gone,
    /// The agent declined to reopen a session it may still have.
    Refused,
}

/// What `session/list` said about a linked session before it was reopened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ai) enum Listing {
    /// The agent does not list its sessions, or the list could not be read.
    Unavailable,
    /// Not among the sessions listed for its directory.
    Absent,
    /// Listed, with the time the agent last updated it if it gave one.
    Listed { updated_at: Option<String> },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListSessionsParams {
    cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListSessionsResponse {
    #[serde(default)]
    sessions: Vec<ListedSession>,
    #[serde(default)]
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedSession {
    session_id: String,
    #[serde(default)]
    updated_at: Option<String>,
}

/// What the agent's `session/list` of `cwd` says about `session_id`, reading page after page
/// until it is found or the pages run out.
pub(super) async fn list_session(
    connection: &AcpConnection,
    session_id: &str,
    cwd: &Path,
) -> Listing {
    let mut cursor = None;
    for _ in 0..MAX_LIST_PAGES {
        let params = ListSessionsParams {
            cwd: cwd.display().to_string(),
            cursor: cursor.take(),
        };
        let page: ListSessionsResponse = match connection.request(METHOD_SESSION_LIST, params).await
        {
            Ok(page) => page,
            Err(error) => {
                log::warn!("Could not list the local agent's sessions: {error:#}");
                return Listing::Unavailable;
            }
        };
        // OpenCode gives a cursor with every page that has sessions, even the last.
        let next = page.next_cursor.filter(|_| !page.sessions.is_empty());
        if let Some(session) = page
            .sessions
            .into_iter()
            .find(|session| session.session_id == session_id)
        {
            return Listing::Listed {
                updated_at: session.updated_at,
            };
        }
        match next {
            Some(next) => cursor = Some(next),
            None => return Listing::Absent,
        }
    }
    Listing::Unavailable
}

/// The linked session an agent of kind `agent`, running in `cwd`, is asked to reopen, or why it
/// starts a new one. `can_reopen` is whether the agent announced a way to reopen sessions.
pub(in crate::ai) fn session_to_reopen<'a>(
    link: Option<&'a SessionLink>,
    agent: &AgentKind,
    cwd: &Path,
    can_reopen: bool,
) -> Result<&'a SessionLink, FreshReason> {
    let link = link.ok_or(FreshReason::NoLink)?;
    if link.agent != *agent {
        Err(FreshReason::OtherAgent)
    } else if !is_same_directory(&link.cwd, cwd) {
        Err(FreshReason::OtherDirectory)
    } else if !can_reopen {
        Err(FreshReason::CannotReopen)
    } else {
        Ok(link)
    }
}

/// Whether `a` and `b` name one directory, through symbolic links such as macOS's `/tmp`. Paths
/// that cannot both be resolved are compared as written.
fn is_same_directory(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (a.canonicalize(), b.canonicalize()),
            (Ok(a), Ok(b)) if a == b
        )
}

/// What came of asking the agent to reopen `link`'s session, given what `session/list` said about
/// it beforehand and whether the agent `reopened` it.
pub(in crate::ai) fn reopen_outcome(
    link: &SessionLink,
    listing: &Listing,
    reopened: bool,
) -> AttachOutcome {
    match (reopened, listing) {
        (
            true,
            Listing::Listed {
                updated_at: Some(now),
            },
        ) => AttachOutcome::Resumed(match &link.updated_at {
            Some(_) if link.turn_open => SessionChange::Unknown,
            Some(seen) if seen == now => SessionChange::Unchanged,
            Some(_) => SessionChange::ChangedOutside,
            None => SessionChange::Unknown,
        }),
        (true, Listing::Listed { updated_at: None } | Listing::Absent | Listing::Unavailable) => {
            AttachOutcome::Resumed(SessionChange::Unknown)
        }
        (false, Listing::Absent) => AttachOutcome::Fresh(FreshReason::Gone),
        (false, Listing::Listed { .. } | Listing::Unavailable) => {
            AttachOutcome::Fresh(FreshReason::Refused)
        }
    }
}

/// The note shown with the prompt the agent took the conversation on for, or `None` when there
/// is nothing the user would not expect. `has_history` is whether the conversation had turns
/// before this one.
pub(in crate::ai) fn attach_notice(outcome: AttachOutcome, has_history: bool) -> Option<String> {
    match outcome {
        AttachOutcome::Resumed(SessionChange::ChangedOutside) => Some(format!(
            "Note from {PRODUCT_NAME}: the agent's session for this conversation was updated \
             outside {PRODUCT_NAME} since its last turn here, so the agent may know of work \
             that is not shown above."
        )),
        AttachOutcome::Resumed(SessionChange::Unchanged | SessionChange::Unknown) => None,
        AttachOutcome::Fresh(_) if has_history => Some(format!(
            "Note from {PRODUCT_NAME}: the agent started a new session, so it does not have the \
             earlier turns of this conversation."
        )),
        AttachOutcome::Fresh(_) => None,
    }
}

/// The links of the conversations the local agent served, one file each under a directory, so
/// that saving one conversation's link never touches another's.
#[derive(Debug, Clone)]
pub(in crate::ai) struct SessionLinks {
    dir: PathBuf,
}

impl SessionLinks {
    /// The links kept with the app's other state.
    pub fn in_app_state() -> Self {
        Self::at(
            warp_core::paths::secure_state_dir()
                .unwrap_or_else(warp_core::paths::state_dir)
                .join("local_agent_sessions"),
        )
    }

    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The conversation's link, or `None` when it has none that can be read.
    pub fn load(&self, conversation_id: AIConversationId) -> Option<SessionLink> {
        let path = self.path(conversation_id);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => {
                log::warn!("Could not read the local agent session link {path:?}: {error}");
                return None;
            }
        };
        serde_json::from_slice(&bytes)
            .inspect_err(|error| {
                log::warn!("Ignoring the unreadable local agent session link {path:?}: {error}");
            })
            .ok()
    }

    /// Whether a link was saved for the conversation, readable or not. Only the first call for a
    /// conversation reads the disk; saves and removals through any `SessionLinks` keep the answer
    /// current.
    pub fn has_link(&self, conversation_id: AIConversationId) -> bool {
        let path = self.path(conversation_id);
        *LINK_EXISTS
            .lock()
            .entry(path)
            .or_insert_with_key(|path| path.is_file())
    }

    /// Replaces the conversation's link. A reader sees the old link or the new one, never part.
    pub fn save(&self, conversation_id: AIConversationId, link: &SessionLink) {
        let path = self.path(conversation_id);
        let written = std::fs::create_dir_all(&self.dir).and_then(|()| {
            // Unique to this save, so another save of the link cannot write into it.
            let partial = path.with_extension(format!("json.{}.partial", Uuid::new_v4()));
            std::fs::write(&partial, serde_json::to_vec(link)?)?;
            std::fs::rename(&partial, &path)
        });
        match written {
            Ok(()) => {
                LINK_EXISTS.lock().insert(path, true);
            }
            Err(error) => {
                log::warn!("Could not save the local agent session link {path:?}: {error}");
                LINK_EXISTS.lock().remove(&path);
            }
        }
    }

    pub fn forget(&self, conversation_id: AIConversationId) {
        let path = self.path(conversation_id);
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                log::warn!("Could not remove the local agent session link {path:?}: {error}");
                LINK_EXISTS.lock().remove(&path);
            }
            Ok(()) | Err(_) => {
                LINK_EXISTS.lock().insert(path, false);
            }
        }
    }

    fn path(&self, conversation_id: AIConversationId) -> PathBuf {
        self.dir.join(format!("{conversation_id}.json"))
    }
}

/// Whether each link file exists, by path. Process-wide because every pane holds its own
/// `SessionLinks` on the same directory. A failed save or removal drops its path, so the next
/// [`SessionLinks::has_link`] reads the disk again.
static LINK_EXISTS: LazyLock<Mutex<HashMap<PathBuf, bool>>> = LazyLock::new(Default::default);

#[cfg(test)]
#[path = "local_link_tests.rs"]
mod tests;
