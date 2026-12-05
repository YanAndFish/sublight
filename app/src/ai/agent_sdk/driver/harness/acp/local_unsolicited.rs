//! Displays unsolicited `session/update` notifications that arrive between prompt turns (for
//! example, when OpenCode resumes the parent session after a background subagent finishes) without
//! an owning `session/prompt` request or end marker.
use std::time::Duration;

use anyhow::Result;
use futures::{FutureExt as _, select, select_biased};

use super::super::connection::InboundNotification;
use super::super::mapping::AcpTurnMapper;
use super::super::protocol::{self, SessionUpdate, SessionUpdateParams, StopReason};
use super::{
    Deadline, DropReason, QueuedFollowUp, TurnCancellation, TurnDriver, TurnOutcome,
    next_late_steer, no_deadline, recv_or_pending, stream_finished_for,
};
use crate::ai::blocklist::{ExternalHarnessCancel, ExternalHarnessPrompt};

/// How long an interrupted unsolicited run drains late notifications before its stream closes.
pub(super) const UNSOLICITED_CANCEL_DRAIN: Duration = Duration::from_millis(200);

enum UnsolicitedWake {
    Notification(Result<InboundNotification, async_channel::RecvError>),
    FollowUp(Result<ExternalHarnessPrompt, async_channel::RecvError>),
    Cancel(Result<ExternalHarnessCancel, async_channel::RecvError>),
    LateSteer(super::SteerAnswer),
    Quiet,
    CancelDeadline,
}

impl TurnDriver {
    /// Opens an unsolicited turn when `notification` is a displayable `session/update` for this
    /// session and the conversation is still bound; otherwise ignores it and keeps
    /// `previous_result`.
    pub(super) async fn handle_between_turns_notification(
        &mut self,
        mapper: &mut AcpTurnMapper,
        notification: InboundNotification,
        quiet_timeout: Duration,
        previous_result: Result<TurnOutcome>,
    ) -> Result<TurnOutcome> {
        if self.follow_ups.is_none() {
            return previous_result;
        }
        let Some(update) = self.parse_unsolicited_update(notification) else {
            return previous_result;
        };
        if !starts_unsolicited_turn(mapper, &update) {
            log::debug!("Ignoring non-displayable ACP session/update received between turns");
            return previous_result;
        }
        self.run_unsolicited_turn(mapper, update, quiet_timeout)
            .await
            .unwrap_or(previous_result)
    }

    async fn run_unsolicited_turn(
        &mut self,
        mapper: &mut AcpTurnMapper,
        first_update: SessionUpdate,
        quiet_timeout: Duration,
    ) -> Option<Result<TurnOutcome>> {
        let next = match self.host.begin_turn(None).await {
            Ok(next) => next,
            Err(error) => {
                log::debug!("Ignoring unsolicited ACP update: could not open turn: {error:#}");
                return None;
            }
        };
        log::info!("Opened unsolicited ACP turn for between-turn updates");
        mapper.start_segment(next.request_id.clone());
        self.turn = next;
        self.state.set_settling(false);
        self.state.set_in_turn(true);

        let drain_timeout = quiet_timeout.min(UNSOLICITED_CANCEL_DRAIN);
        let mut cancel_by: Option<TurnCancellation> = None;
        let mut cancel_deadline = no_deadline();

        if self
            .apply_unsolicited_update(mapper, first_update)
            .await
            .is_ok()
        {
            let mut quiet = self.unsolicited_quiet_deadline(mapper, quiet_timeout);
            loop {
                let cancels = self.cancels.as_ref();
                let follow_ups = self.follow_ups.as_ref();
                let notifications = &self.notifications;
                let late_steers = &self.late_steers;
                let mut quiet_ref = &mut quiet;
                let mut cancel_deadline_ref = &mut cancel_deadline;
                let wake = select_biased! {
                    interrupt = recv_or_pending(cancels).fuse() => {
                        UnsolicitedWake::Cancel(interrupt)
                    }
                    _ = cancel_deadline_ref => UnsolicitedWake::CancelDeadline,
                    _ = quiet_ref => UnsolicitedWake::Quiet,
                    result = next_late_steer(late_steers).fuse() => {
                        UnsolicitedWake::LateSteer(result)
                    }
                    input = async {
                        select! {
                            follow_up = recv_or_pending(follow_ups).fuse() => {
                                UnsolicitedWake::FollowUp(follow_up)
                            }
                            notification = notifications.recv().fuse() => {
                                UnsolicitedWake::Notification(notification)
                            }
                        }
                    }.fuse() => input,
                };
                match wake {
                    UnsolicitedWake::Notification(Ok(notification)) => {
                        let Some(update) = self.parse_unsolicited_update(notification) else {
                            continue;
                        };
                        match self.apply_unsolicited_update(mapper, update).await {
                            Ok(true) => {
                                quiet = if cancel_by.is_some() {
                                    (self.timer_factory)(drain_timeout)
                                } else {
                                    self.unsolicited_quiet_deadline(mapper, quiet_timeout)
                                };
                            }
                            Ok(false) => {}
                            Err(error) => {
                                log::warn!("Failed to apply unsolicited ACP update: {error:#}");
                                break;
                            }
                        }
                    }
                    UnsolicitedWake::Notification(Err(_)) => break,
                    UnsolicitedWake::Quiet => {
                        let mut got_update = false;
                        let mut failed = false;
                        while let Ok(notification) = self.notifications.try_recv() {
                            if let Some(update) = self.parse_unsolicited_update(notification) {
                                match self.apply_unsolicited_update(mapper, update).await {
                                    Ok(applied) => got_update |= applied,
                                    Err(error) => {
                                        log::warn!(
                                            "Failed to apply buffered unsolicited ACP update: {error:#}"
                                        );
                                        failed = true;
                                        break;
                                    }
                                }
                            }
                        }
                        if !failed && cancel_by.is_none() && got_update {
                            quiet = self.unsolicited_quiet_deadline(mapper, quiet_timeout);
                            continue;
                        }
                        break;
                    }
                    UnsolicitedWake::FollowUp(Ok(prompt)) => {
                        if cancel_by.is_none() && !mapper.has_unfinished_tool_calls() {
                            self.queued.push_back(QueuedFollowUp::new(prompt, None));
                            break;
                        }
                        self.hold_follow_up(prompt).await;
                        if cancel_by.is_none() {
                            cancel_by = Some(TurnCancellation::FollowUp);
                            cancel_deadline = (self.timer_factory)(self.cancel_deadline);
                            quiet = (self.timer_factory)(drain_timeout);
                            if let Err(error) = self.send_cancel().await {
                                log::warn!(
                                    "Failed to cancel unsolicited ACP run for follow-up: {error:#}"
                                );
                                break;
                            }
                        }
                    }
                    UnsolicitedWake::FollowUp(Err(_)) => self.follow_ups = None,
                    UnsolicitedWake::Cancel(Ok(ExternalHarnessCancel)) => {
                        if cancel_by != Some(TurnCancellation::Interrupt) {
                            cancel_by = Some(TurnCancellation::Interrupt);
                            cancel_deadline = (self.timer_factory)(self.cancel_deadline);
                            quiet = (self.timer_factory)(drain_timeout);
                            if let Err(error) = self.send_cancel().await {
                                log::warn!("Failed to cancel unsolicited ACP run: {error:#}");
                                break;
                            }
                        } else {
                            self.connection
                                .cancel_pending_permission_requests(&self.session_id)
                                .await;
                        }
                    }
                    UnsolicitedWake::Cancel(Err(_)) => self.cancels = None,
                    UnsolicitedWake::LateSteer((_, result)) => self.note_late_steer(result),
                    UnsolicitedWake::CancelDeadline => match cancel_by {
                        Some(TurnCancellation::Interrupt) => {
                            log::warn!(
                                "Unsolicited ACP run did not stop within {:?} of session/cancel; \
                                 interrupting its terminal",
                                self.cancel_deadline
                            );
                            self.host.interrupt_terminal().await;
                            self.fail_queued(DropReason::CancelTimedOut).await;
                            break;
                        }
                        Some(TurnCancellation::FollowUp) => {
                            log::info!(
                                "Unsolicited ACP follow-up cancel grace expired; continuing with \
                                 held follow-ups"
                            );
                            break;
                        }
                        None => unreachable!(),
                    },
                }
            }
        }

        let cancelled = cancel_by.is_some();
        if cancelled {
            self.connection
                .cancel_pending_permission_requests(&self.session_id)
                .await;
        }
        let finish_events = mapper.finish_events();
        if let Err(error) = self.apply_events(mapper, finish_events).await {
            log::warn!("Failed to settle unsolicited ACP tool calls: {error}");
        }
        if self.notifications.is_closed() {
            self.fail_queued(DropReason::AgentDisconnected).await;
        }
        let has_follow_ups = !self.pending_follow_ups().is_empty();
        self.state.set_settling(has_follow_ups);
        let stream_id = self.turn.stream_id.clone();
        let outcome = if cancelled {
            let by = if has_follow_ups {
                TurnCancellation::FollowUp
            } else {
                TurnCancellation::Interrupt
            };
            self.host.cancel_turn(stream_id, by).await;
            TurnOutcome::Cancelled
        } else {
            self.finish_turn(stream_id, stream_finished_for(StopReason::EndTurn))
                .await;
            TurnOutcome::Stopped(StopReason::EndTurn)
        };
        self.request_save().await;
        self.state.set_in_turn(false);
        Some(Ok(outcome))
    }

    fn parse_unsolicited_update(
        &mut self,
        notification: InboundNotification,
    ) -> Option<SessionUpdate> {
        if notification.method != protocol::METHOD_SESSION_UPDATE {
            log::debug!(
                "Ignoring ACP notification {} received between turns",
                notification.method
            );
            return None;
        }
        let params: SessionUpdateParams = match serde_json::from_value(notification.params) {
            Ok(params) => params,
            Err(error) => {
                log::warn!("Ignoring unparseable ACP session/update between turns: {error}");
                return None;
            }
        };
        if params
            .session_id
            .as_deref()
            .is_some_and(|id| id != self.session_id)
        {
            log::debug!("Ignoring ACP session/update for another session received between turns");
            return None;
        }
        if let SessionUpdate::AgentMessageChunk { content, .. } = &params.update
            && self.suppressed_startup_message.as_deref() == Some(content.as_text().trim())
        {
            self.suppressed_startup_message = None;
            return None;
        }
        Some(params.update)
    }

    async fn apply_unsolicited_update(
        &mut self,
        mapper: &mut AcpTurnMapper,
        update: SessionUpdate,
    ) -> Result<bool> {
        let events = mapper.map_update(update);
        if events.is_empty() {
            return Ok(false);
        }
        self.apply_events(mapper, events).await?;
        Ok(true)
    }

    fn unsolicited_quiet_deadline(
        &self,
        mapper: &AcpTurnMapper,
        quiet_timeout: Duration,
    ) -> Deadline {
        if mapper.has_unfinished_tool_calls() {
            no_deadline()
        } else {
            (self.timer_factory)(quiet_timeout)
        }
    }
}

fn starts_unsolicited_turn(mapper: &AcpTurnMapper, update: &SessionUpdate) -> bool {
    match update {
        SessionUpdate::AgentMessageChunk { content, .. }
        | SessionUpdate::AgentThoughtChunk { content, .. } => !content.as_text().is_empty(),
        SessionUpdate::ToolCall { .. } => true,
        SessionUpdate::ToolCallUpdate { call } => !mapper.is_finished_tool_call(&call.tool_call_id),
        SessionUpdate::Plan { entries } => !entries.is_empty(),
        SessionUpdate::UserMessageChunk {}
        | SessionUpdate::UsageUpdate {}
        | SessionUpdate::Unsupported => false,
    }
}
