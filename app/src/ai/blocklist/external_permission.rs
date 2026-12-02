//! The permission requests of an agent that runs its own tool calls, while they wait on the user.
//! The agent decides what to ask; the app only relays the user's choice back to it.

use std::collections::{HashMap, VecDeque};

use futures::channel::oneshot;
use warpui::{Entity, ModelContext};

use crate::ai::agent::AIAgentExchangeId;
use crate::ai::agent::conversation::AIConversationId;
use crate::ai::agent_sdk::driver::harness::acp::local::PermissionPrompt;

/// Tells one request from every other, so a choice made for one never answers a later one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ai) struct PermissionRequestId(u64);

/// Pending requests per conversation. A request stays exactly as long as the agent waits for its
/// answer.
#[derive(Default)]
pub(in crate::ai) struct ExternalPermissionRequests {
    conversations: HashMap<AIConversationId, ConversationRequests>,
    requests_made: u64,
}

/// Never empty.
struct ConversationRequests {
    /// The exchange whose block shows the requests: the conversation's latest.
    exchange_id: AIAgentExchangeId,
    /// Oldest first; only the oldest is put to the user.
    pending: VecDeque<PendingPermission>,
}

struct PendingPermission {
    id: PermissionRequestId,
    prompt: PermissionPrompt,
    /// Dropping it answers `cancelled`.
    answer: oneshot::Sender<String>,
}

/// The request a conversation asks the user now.
pub(in crate::ai) struct CurrentPermission<'a> {
    pub id: PermissionRequestId,
    pub exchange_id: AIAgentExchangeId,
    pub prompt: &'a PermissionPrompt,
}

/// The user's answer to a request. Dropping it withdraws the request.
pub(in crate::ai) struct PermissionAnswer {
    chosen: oneshot::Receiver<String>,
    /// Its drop tells the requests that the agent no longer waits.
    _waiting: oneshot::Sender<()>,
}

impl PermissionAnswer {
    /// The chosen option id, or `None` when the request ended without a choice.
    pub(in crate::ai) async fn chosen(self) -> Option<String> {
        self.chosen.await.ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ai) enum ExternalPermissionEvent {
    /// The conversation's current request, or the block showing it, changed.
    Changed(AIConversationId),
}

impl ExternalPermissionRequests {
    /// Queues `prompt` behind the conversation's other requests, all shown in `exchange_id`'s
    /// block from now on.
    pub(in crate::ai) fn ask(
        &mut self,
        conversation_id: AIConversationId,
        exchange_id: AIAgentExchangeId,
        prompt: PermissionPrompt,
        ctx: &mut ModelContext<Self>,
    ) -> PermissionAnswer {
        self.requests_made += 1;
        let id = PermissionRequestId(self.requests_made);
        let (answer, chosen) = oneshot::channel();
        let (waiting, withdrawn) = oneshot::channel::<()>();
        ctx.spawn(withdrawn, move |me, _, ctx| {
            me.remove(conversation_id, id, ctx)
        });
        let request = PendingPermission { id, prompt, answer };
        self.conversations
            .entry(conversation_id)
            .and_modify(|requests| {
                requests.exchange_id = exchange_id;
            })
            .or_insert_with(|| ConversationRequests {
                exchange_id,
                pending: VecDeque::new(),
            })
            .pending
            .push_back(request);
        ctx.emit(ExternalPermissionEvent::Changed(conversation_id));
        PermissionAnswer {
            chosen,
            _waiting: waiting,
        }
    }

    pub(in crate::ai) fn current(
        &self,
        conversation_id: AIConversationId,
    ) -> Option<CurrentPermission<'_>> {
        let requests = self.conversations.get(&conversation_id)?;
        let request = requests.pending.front()?;
        Some(CurrentPermission {
            id: request.id,
            exchange_id: requests.exchange_id,
            prompt: &request.prompt,
        })
    }

    #[cfg(test)]
    pub(in crate::ai) fn waiting(&self, conversation_id: AIConversationId) -> usize {
        self.conversations
            .get(&conversation_id)
            .map_or(0, |requests| requests.pending.len())
    }

    /// Moves the conversation's requests to `exchange_id`'s block.
    pub(in crate::ai) fn show_in_exchange(
        &mut self,
        conversation_id: AIConversationId,
        exchange_id: AIAgentExchangeId,
        ctx: &mut ModelContext<Self>,
    ) {
        if let Some(requests) = self.conversations.get_mut(&conversation_id)
            && requests.exchange_id != exchange_id
        {
            requests.exchange_id = exchange_id;
            ctx.emit(ExternalPermissionEvent::Changed(conversation_id));
        }
    }

    /// Answers `id` with `option_id`, or `cancelled` for `None`, if it is still the request the
    /// conversation asks.
    pub(in crate::ai) fn answer(
        &mut self,
        conversation_id: AIConversationId,
        id: PermissionRequestId,
        option_id: Option<String>,
        ctx: &mut ModelContext<Self>,
    ) {
        if self
            .current(conversation_id)
            .is_none_or(|current| current.id != id)
        {
            return;
        }
        if let Some(request) = self.remove(conversation_id, id, ctx)
            && let Some(option_id) = option_id
        {
            let _ = request.answer.send(option_id);
        }
    }

    /// Answers every request of `conversation_id` `cancelled`.
    pub(in crate::ai) fn clear(
        &mut self,
        conversation_id: AIConversationId,
        ctx: &mut ModelContext<Self>,
    ) {
        if self.conversations.remove(&conversation_id).is_some() {
            ctx.emit(ExternalPermissionEvent::Changed(conversation_id));
        }
    }

    fn remove(
        &mut self,
        conversation_id: AIConversationId,
        id: PermissionRequestId,
        ctx: &mut ModelContext<Self>,
    ) -> Option<PendingPermission> {
        let requests = self.conversations.get_mut(&conversation_id)?;
        let position = requests
            .pending
            .iter()
            .position(|request| request.id == id)?;
        let request = requests.pending.remove(position)?;
        if requests.pending.is_empty() {
            self.conversations.remove(&conversation_id);
        }
        ctx.emit(ExternalPermissionEvent::Changed(conversation_id));
        Some(request)
    }
}

impl Entity for ExternalPermissionRequests {
    type Event = ExternalPermissionEvent;
}

#[cfg(test)]
#[path = "external_permission_tests.rs"]
mod tests;
