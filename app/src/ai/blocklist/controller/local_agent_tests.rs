use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use warp_core::offline::override_offline;
use warp_files::FileModel;
use warp_multi_agent_api::message::Message as MessageKind;
use warp_util::path::resolve_executable;
use warpui::r#async::Timer;
use warpui::keymap::Keystroke;
use warpui::{App, AppContext, ModelHandle, TypedActionView as _, ViewHandle};

use super::*;
use crate::ai::agent::{
    AIAgentExchangeId, AIAgentOutputStatus, EntrypointType, FinishedAIAgentOutput,
};
use crate::ai::agent_sdk::driver::harness::acp::local::PermissionSubject;
use crate::ai::blocklist::CancellationRoute;
use crate::ai::blocklist::block::external_permission_prompt::{
    self, ExternalPermissionPrompt, ExternalPermissionPromptAction,
};
use crate::ai::blocklist::controller::RequestInput;
use crate::ai::blocklist::controller::response_stream::RecoveryBudget;
use crate::ai::blocklist::inline_action::code_diff_view::{CodeDiffState, CodeDiffView};
use crate::terminal::TerminalView;
use crate::test_util::terminal::{add_window_with_terminal, initialize_app_for_terminal_view};

const FAKE_AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/ai/agent_sdk/driver/harness/acp/testdata/local_fake_agent.mjs"
);

const PROMPT: &str = "tidy the notes";

/// Bounds every wait on the agent, so a session that goes wrong fails its test instead of hanging.
const TIMEOUT: Duration = Duration::from_secs(30);

fn fake_agent(flags: &[&str]) -> LocalAgentLaunch {
    assert!(
        resolve_executable("node").is_some(),
        "the local agent tests run their fake agent with Node.js; install it and put `node` on PATH"
    );
    LocalAgentLaunch {
        program: "node".to_owned(),
        args: std::iter::once(FAKE_AGENT)
            .chain(flags.iter().copied())
            .map(str::to_owned)
            .collect(),
        cwd: std::env::temp_dir(),
        path_env: None,
        cancels_on_reject: true,
    }
}

/// Where a fake agent logs every message it receives, through `--log`.
struct WireLog(PathBuf);

impl WireLog {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("local-agent-wire-{}.jsonl", uuid::Uuid::new_v4())))
    }

    fn flag(&self) -> String {
        self.0.display().to_string()
    }

    /// The methods of the messages the agent received, in order.
    fn methods_received(&self) -> Vec<String> {
        std::fs::read_to_string(&self.0)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let entry: serde_json::Value = serde_json::from_str(line).unwrap();
                (entry["dir"] == "in")
                    .then(|| entry["msg"]["method"].as_str().map(str::to_owned))
                    .flatten()
            })
            .collect()
    }
}

impl Drop for WireLog {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What the controller told its subscribers.
#[derive(Debug, Clone, PartialEq)]
enum Emitted {
    SentRequest { is_queued_prompt: bool },
    FinishedReceivingOutput(AIConversationId),
}

struct Pane {
    terminal: ViewHandle<TerminalView>,
    controller: ModelHandle<BlocklistAIController>,
    emitted: Rc<RefCell<Vec<Emitted>>>,
}

impl Pane {
    /// A pane whose prompts go to the fake agent run with `flags`.
    fn new(app: &mut App, flags: &[&str]) -> Self {
        initialize_app_for_terminal_view(app);
        // The diff of an edit the agent made is drawn from its payload by the code views.
        app.add_singleton_model(FileModel::new);
        app.update(external_permission_prompt::init);
        let terminal = add_window_with_terminal(app, None);
        let controller = terminal.read(app, |view, _| view.ai_controller().clone());
        let pane = Self {
            terminal,
            controller,
            emitted: Rc::default(),
        };
        pane.use_agent(app, flags);
        let emitted = pane.emitted.clone();
        app.update(|ctx| {
            ctx.subscribe_to_model(&pane.controller, move |_, event, _| match event {
                BlocklistAIControllerEvent::SentRequest {
                    is_queued_prompt, ..
                } => emitted.borrow_mut().push(Emitted::SentRequest {
                    is_queued_prompt: *is_queued_prompt,
                }),
                BlocklistAIControllerEvent::FinishedReceivingOutput {
                    conversation_id, ..
                } => emitted
                    .borrow_mut()
                    .push(Emitted::FinishedReceivingOutput(*conversation_id)),
                _ => {}
            });
        });
        pane
    }

    /// Runs the sessions started from now on with `flags`.
    fn use_agent(&self, app: &mut App, flags: &[&str]) {
        self.use_launch(app, fake_agent(flags));
    }

    fn use_launch(&self, app: &mut App, launch: LocalAgentLaunch) {
        self.controller.update(app, |controller, _| {
            controller.local_agent.launch = Some(launch);
        });
    }

    /// Submits `query` as a new conversation and returns it.
    fn prompt_new_conversation(&self, app: &mut App, query: &str) -> AIConversationId {
        self.controller.update(app, |controller, ctx| {
            controller.send_user_query_in_new_conversation(
                query.to_owned(),
                None,
                EntrypointType::UserInitiated,
                None,
                ctx,
            );
            BlocklistAIHistoryModel::as_ref(ctx)
                .active_conversation_id(controller.terminal_surface_id)
                .expect("the prompt opened a conversation")
        })
    }

    fn prompt(&self, app: &mut App, id: AIConversationId, query: &str) {
        self.controller.update(app, |controller, ctx| {
            assert!(controller.send_user_query_in_conversation(query.to_owned(), id, None, ctx));
        });
    }

    fn agent_pid(&self, app: &App) -> Option<u32> {
        self.controller.read(app, |controller, _| {
            controller
                .local_agent
                .binding
                .as_ref()?
                .session
                .as_ref()?
                .pid()
        })
    }

    async fn wait_for_agent_pid(&self, app: &App) -> u32 {
        wait_until(app, "the agent is running", |_| {
            self.agent_pid(app).is_some()
        })
        .await;
        self.agent_pid(app).unwrap()
    }

    fn emitted(&self) -> Vec<Emitted> {
        self.emitted.borrow().clone()
    }

    /// Stops the running turn the way the status bar's Stop button and ctrl-c do.
    fn press_stop(&self, app: &mut App) {
        let status_bar = self.terminal.read(app, |terminal, ctx| {
            terminal.input().as_ref(ctx).agent_status_bar().clone()
        });
        status_bar.update(app, |status_bar, ctx| status_bar.handle_ctrl_c(ctx));
    }

    /// The permission prompts on screen in the pane.
    fn shown_prompts(&self, ctx: &AppContext) -> Vec<ViewHandle<ExternalPermissionPrompt>> {
        ctx.views_of_type::<ExternalPermissionPrompt>(self.terminal.window_id(ctx))
            .unwrap_or_default()
            .into_iter()
            .filter(|prompt| prompt.as_ref(ctx).is_asking())
            .collect()
    }

    /// What the conversation's current permission request is about, and the exchange whose block
    /// shows it.
    fn current_request(
        &self,
        ctx: &AppContext,
        id: AIConversationId,
    ) -> Option<(PermissionSubject, AIAgentExchangeId)> {
        self.controller
            .as_ref(ctx)
            .external_permission_requests()
            .as_ref(ctx)
            .current(id)
            .map(|request| (request.prompt.subject.clone(), request.exchange_id))
    }

    fn waiting_requests(&self, ctx: &AppContext, id: AIConversationId) -> usize {
        self.controller
            .as_ref(ctx)
            .external_permission_requests()
            .as_ref(ctx)
            .waiting(id)
    }

    /// Waits until the one prompt on screen asks about `subject`, and returns it.
    async fn wait_for_prompt(
        &self,
        app: &App,
        id: AIConversationId,
        subject: impl Fn(&PermissionSubject) -> bool,
    ) -> ViewHandle<ExternalPermissionPrompt> {
        wait_until(app, "the permission prompt shows", |ctx| {
            self.shown_prompts(ctx).len() == 1
                && self
                    .current_request(ctx, id)
                    .is_some_and(|(asked, _)| subject(&asked))
        })
        .await;
        app.read(|ctx| self.shown_prompts(ctx).remove(0))
    }

    fn press(&self, app: &mut App, prompt: &ViewHandle<ExternalPermissionPrompt>, key: &str) {
        let window_id = app.read(|ctx| self.terminal.window_id(ctx));
        let handled = app
            .dispatch_keystroke(
                window_id,
                &[prompt.id()],
                &Keystroke::parse(key).expect("a valid keystroke"),
                false,
            )
            .expect("the keystroke is dispatched");
        assert!(handled, "`{key}` is bound in the prompt");
    }

    /// Picks the option at `index` the way clicking its button does.
    fn click_option(
        &self,
        app: &mut App,
        prompt: &ViewHandle<ExternalPermissionPrompt>,
        index: usize,
    ) {
        prompt.update(app, |prompt, ctx| {
            prompt.handle_action(&ExternalPermissionPromptAction::Choose(index), ctx);
        });
    }

    /// Whether the pane's shell ran a command containing `command`.
    fn ran_in_pane(&self, ctx: &AppContext, command: &str) -> bool {
        self.controller
            .as_ref(ctx)
            .terminal_model
            .lock()
            .block_list()
            .blocks()
            .iter()
            .any(|block| block.command_to_string().contains(command))
    }
}

fn is_command(command: &'static str) -> impl Fn(&PermissionSubject) -> bool {
    move |subject| *subject == PermissionSubject::Command(command.to_owned())
}

fn is_edit_of_notes(subject: &PermissionSubject) -> bool {
    matches!(subject, PermissionSubject::Edits(edits)
        if edits.len() == 1 && edits[0].path.ends_with("notes.txt"))
}

fn latest_exchange(ctx: &AppContext, id: AIConversationId) -> Option<AIAgentExchangeId> {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)?
        .latest_visible_exchange()
        .map(|exchange| exchange.id)
}

fn blocked_on(title: &str) -> ConversationStatus {
    ConversationStatus::Blocked {
        blocked_action: format!("Needs your permission: {title}"),
    }
}

/// Lets the app run until `done` holds, failing the test after about [`TIMEOUT`].
async fn wait_until(app: &App, what: &str, done: impl Fn(&AppContext) -> bool) {
    const POLL: Duration = Duration::from_millis(10);
    for _ in 0..TIMEOUT.as_millis() / POLL.as_millis() {
        if app.read(&done) {
            return;
        }
        Timer::after(POLL).await;
    }
    panic!("{what} did not happen within {TIMEOUT:?}");
}

fn status(ctx: &AppContext, id: AIConversationId) -> ConversationStatus {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .expect("the conversation exists")
        .status()
        .clone()
}

/// The conversation's messages in order, one line each.
fn transcript(ctx: &AppContext, id: AIConversationId) -> Vec<String> {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .and_then(|conversation| conversation.get_root_task())
        .into_iter()
        .flat_map(|task| task.messages())
        .filter_map(|message| match &message.message {
            Some(MessageKind::UserQuery(query)) => Some(format!("user: {}", query.query)),
            Some(MessageKind::AgentOutput(output)) => Some(format!("agent: {}", output.text)),
            _ => None,
        })
        .collect()
}

/// The prompt each of the conversation's blocks is headed by, in order. A block shows the first
/// input of its exchange.
fn block_prompts(ctx: &AppContext, id: AIConversationId) -> Vec<String> {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .unwrap()
        .root_task_exchanges()
        .filter_map(|exchange| exchange.input.first()?.user_query())
        .collect()
}

fn count(lines: &[String], wanted: &str) -> usize {
    lines.iter().filter(|line| *line == wanted).count()
}

/// The card the conversation's latest turn failed with: its title, message, and actions.
fn failure_card(
    ctx: &AppContext,
    id: AIConversationId,
) -> Option<(String, String, Vec<ChatGPTSubscriptionErrorActionKind>)> {
    let conversation = BlocklistAIHistoryModel::as_ref(ctx).conversation(&id)?;
    match &conversation.latest_exchange()?.output_status {
        AIAgentOutputStatus::Finished {
            finished_output:
                FinishedAIAgentOutput::Error {
                    error:
                        RenderableAIError::ChatGPTSubscriptionError {
                            title,
                            message,
                            actions,
                            ..
                        },
                    ..
                },
        } => Some((
            title.clone(),
            message.clone(),
            actions.iter().map(|action| action.kind.clone()).collect(),
        )),
        _ => None,
    }
}

fn exchange_cancel_reasons(ctx: &AppContext, id: AIConversationId) -> Vec<CancellationReason> {
    BlocklistAIHistoryModel::as_ref(ctx)
        .conversation(&id)
        .unwrap()
        .root_task_exchanges()
        .filter_map(|exchange| exchange.output_status.cancel_reason().copied())
        .collect()
}

fn is_running(pid: u32) -> bool {
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap());
    nix::sys::signal::kill(pid, None).is_ok()
}

async fn wait_for_exit(app: &App, pid: u32) {
    wait_until(app, "the agent exits", |_| !is_running(pid)).await;
}

#[test]
fn a_prompt_in_a_new_conversation_is_answered_by_the_local_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);

        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        app.read(|ctx| {
            assert_eq!(
                transcript(ctx, id),
                [format!("user: {PROMPT}")],
                "the prompt shows before the agent starts"
            );
            assert!(
                !pane
                    .controller
                    .as_ref(ctx)
                    .has_active_stream_for_conversation(id, ctx),
                "nothing is requested from the server"
            );
        });
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        wait_until(&app, "the end of output is announced", |_| {
            pane.emitted().len() == 2
        })
        .await;

        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert_eq!(transcript.first(), Some(&format!("user: {PROMPT}")));
            assert!(
                transcript.contains(&format!("agent: Working on: {PROMPT}")),
                "{transcript:#?}"
            );
            assert_eq!(transcript.last().map(String::as_str), Some("agent: Done."));
        });
        assert_eq!(
            pane.emitted(),
            [
                Emitted::SentRequest {
                    is_queued_prompt: false
                },
                Emitted::FinishedReceivingOutput(id),
            ]
        );
    });
}

#[test]
fn a_follow_up_sent_mid_turn_joins_the_turn_instead_of_cancelling_it() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--delay-ms", "100"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the agent starts answering", |ctx| {
            transcript(ctx, id)
                .iter()
                .any(|line| line.starts_with("agent: Working on:"))
        })
        .await;

        // A queued prompt is sent the way the input sends it: after cancelling the conversation's
        // progress to make way for it.
        pane.controller.update(&mut app, |controller, ctx| {
            controller.cancel_conversation_progress(
                id,
                CancellationReason::FollowUpSubmitted {
                    is_for_same_conversation: true,
                },
                ctx,
            );
        });
        pane.prompt(&mut app, id, "and sort them");
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;

        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            let echo = transcript
                .iter()
                .position(|line| line == "user: and sort them")
                .expect("the follow-up is shown");
            let reply = transcript
                .iter()
                .position(|line| line == "agent: Steered: and sort them")
                .expect("the agent took the follow-up into its turn");
            assert!(echo < reply, "{transcript:#?}");
            assert_eq!(count(&transcript, "agent: Done."), 1, "{transcript:#?}");
            assert_eq!(exchange_cancel_reasons(ctx, id), []);
            assert_eq!(
                block_prompts(ctx, id),
                [PROMPT, "and sort them"],
                "the follow-up heads a block of its own"
            );
        });
    });
}

#[test]
fn edits_the_agent_made_show_as_view_only_diffs() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;

        let diffs = app.read(|ctx| {
            ctx.views_of_type::<CodeDiffView>(pane.terminal.window_id(ctx))
                .unwrap_or_default()
        });
        // The agent's edit to notes.txt and the file it created.
        assert_eq!(diffs.len(), 2);
        for diff in diffs {
            diff.read(&app, |diff, _| {
                // Only a diff waiting for the user offers Accept, Refine and Edit, and every
                // way to accept or edit one is refused in view-only mode.
                assert!(
                    matches!(diff.state(), CodeDiffState::ViewOnly { .. }),
                    "{:?}",
                    diff.state()
                );
            });
        }
    });
}

#[test]
fn a_follow_up_after_the_turn_ended_runs_in_the_same_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the first turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        pane.prompt(&mut app, id, "and sort them");
        wait_until(&app, "the second turn ends", |ctx| {
            count(&transcript(ctx, id), "agent: Done.") == 2
                && status(ctx, id) == ConversationStatus::Success
        })
        .await;

        assert_eq!(pane.agent_pid(&app), Some(pid));
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(transcript.contains(&"user: and sort them".to_owned()));
            // The agent reports the servers it was given once per session.
            assert_eq!(
                count(&transcript, "agent: mcpServers: []"),
                1,
                "{transcript:#?}"
            );
        });
    });
}

#[test]
fn stopping_a_turn_cancels_it_through_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--delay-ms", "200"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the agent starts answering", |ctx| {
            transcript(ctx, id)
                .iter()
                .any(|line| line.starts_with("agent: Working on:"))
        })
        .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        let route = pane.controller.update(&mut app, |controller, ctx| {
            controller.cancel_conversation_progress_routed(
                id,
                CancellationReason::ManuallyCancelled,
                ctx,
            )
        });
        assert_eq!(route, CancellationRoute::ExternalHarness);
        wait_until(&app, "the turn is cancelled", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        wait_until(&app, "the end of output is announced", |_| {
            pane.emitted()
                .contains(&Emitted::FinishedReceivingOutput(id))
        })
        .await;

        app.read(|ctx| {
            assert!(!transcript(ctx, id).contains(&"agent: Done.".to_owned()));
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
        });
        assert!(is_running(pid), "the session stays up for a follow-up");
    });
}

#[test]
fn the_status_bar_stop_ends_the_turn_through_the_agent() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--delay-ms", "200"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the agent starts answering", |ctx| {
            transcript(ctx, id)
                .iter()
                .any(|line| line.starts_with("agent: Working on:"))
        })
        .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        pane.press_stop(&mut app);

        wait_until(&app, "the turn is cancelled", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        app.read(|ctx| {
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
        });
        // The agent ended the stopped turn: a prompt sent now runs in the same session, and only
        // its own turn finishes.
        pane.prompt(&mut app, id, "and sort them");
        wait_until(&app, "the next prompt is answered", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        assert_eq!(pane.agent_pid(&app), Some(pid));
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert_eq!(count(&transcript, "agent: Done."), 1, "{transcript:#?}");
        });
    });
}

#[test]
fn a_prompt_for_another_conversation_stops_the_first_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let first_wire = WireLog::new();
        let pane = Pane::new(
            &mut app,
            &["--delay-ms", "5000", "--log", &first_wire.flag()],
        );
        let first = pane.prompt_new_conversation(&mut app, PROMPT);
        let first_pid = pane.wait_for_agent_pid(&app).await;
        wait_until(&app, "the first agent starts answering", |ctx| {
            transcript(ctx, first)
                .iter()
                .any(|line| line.starts_with("agent: Working on:"))
        })
        .await;

        pane.use_agent(&mut app, &[]);
        let second = pane.prompt_new_conversation(&mut app, "something else");
        assert_ne!(first, second);

        app.read(|ctx| {
            assert_eq!(status(ctx, first), ConversationStatus::Cancelled);
            assert_eq!(
                exchange_cancel_reasons(ctx, first),
                [CancellationReason::FollowUpSubmitted {
                    is_for_same_conversation: false
                }]
            );
        });
        assert!(
            pane.emitted()
                .contains(&Emitted::FinishedReceivingOutput(first))
        );
        wait_for_exit(&app, first_pid).await;
        assert!(
            first_wire
                .methods_received()
                .contains(&"session/cancel".to_owned()),
            "the first agent's turn was cancelled before it was let go"
        );
        wait_until(&app, "the second conversation is answered", |ctx| {
            status(ctx, second) == ConversationStatus::Success
        })
        .await;
        let second_pid = pane.wait_for_agent_pid(&app).await;
        assert_ne!(second_pid, first_pid);

        // The stopped session leaves both conversations alone: the second keeps its session.
        pane.prompt(&mut app, second, "and then");
        wait_until(&app, "the follow-up is answered", |ctx| {
            count(&transcript(ctx, second), "agent: Done.") == 2
                && status(ctx, second) == ConversationStatus::Success
        })
        .await;
        assert_eq!(pane.agent_pid(&app), Some(second_pid));
        app.read(|ctx| {
            assert_eq!(status(ctx, first), ConversationStatus::Cancelled);
            assert!(failure_card(ctx, first).is_none());
        });
    });
}

#[test]
fn deleting_the_conversation_stops_its_session() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        pane.controller.update(&mut app, |controller, ctx| {
            let terminal_surface_id = controller.terminal_surface_id;
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |history, ctx| {
                history.delete_conversation(id, Some(terminal_surface_id), ctx);
            });
        });

        wait_for_exit(&app, pid).await;
        assert_eq!(pane.agent_pid(&app), None);
    });
}

#[test]
fn an_agent_that_requires_signing_in_ends_the_turn_with_the_sign_in_card() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--auth-required"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        wait_until(&app, "the turn fails", |ctx| {
            status(ctx, id) == ConversationStatus::Error
        })
        .await;

        app.read(|ctx| {
            let (_, message, actions) = failure_card(ctx, id).expect("the turn ends with a card");
            assert!(message.contains(SIGN_IN_COMMAND), "{message}");
            assert_eq!(
                actions,
                [ChatGPTSubscriptionErrorActionKind::CopyText {
                    text: SIGN_IN_COMMAND.to_owned()
                }]
            );
        });
        wait_until(&app, "the end of output is announced", |_| {
            pane.emitted()
                .contains(&Emitted::FinishedReceivingOutput(id))
        })
        .await;
    });
}

#[test]
fn a_missing_agent_ends_the_turn_with_the_install_card() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);
        pane.use_launch(
            &mut app,
            LocalAgentLaunch {
                program: "sublight-test-no-such-agent".to_owned(),
                args: Vec::new(),
                cwd: std::env::temp_dir(),
                path_env: Some("/nonexistent".to_owned()),
                cancels_on_reject: true,
            },
        );
        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        wait_until(&app, "the turn fails", |ctx| {
            status(ctx, id) == ConversationStatus::Error
        })
        .await;

        app.read(|ctx| {
            let (_, message, actions) = failure_card(ctx, id).expect("the turn ends with a card");
            assert!(message.contains("sublight-test-no-such-agent"), "{message}");
            assert_eq!(
                actions,
                [ChatGPTSubscriptionErrorActionKind::OpenUrl {
                    url: INSTALL_GUIDE_URL.to_owned()
                }]
            );
        });
    });
}

#[test]
fn an_agent_that_crashes_mid_turn_ends_the_turn_and_the_next_prompt_starts_a_new_one() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        // The fifth update announces the shell call.
        let pane = Pane::new(&mut app, &["--crash-after", "5"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let crashed_pid = pane.wait_for_agent_pid(&app).await;

        wait_until(&app, "the turn fails", |ctx| {
            status(ctx, id) == ConversationStatus::Error
        })
        .await;
        app.read(|ctx| {
            let (_, message, actions) = failure_card(ctx, id).expect("the turn ends with a card");
            assert!(!message.is_empty());
            assert_eq!(actions, []);
            assert!(transcript(ctx, id).contains(&"agent: mcpServers: []".to_owned()));
        });
        wait_until(&app, "the session is let go", |_| {
            pane.agent_pid(&app).is_none()
        })
        .await;

        pane.use_agent(&mut app, &[]);
        pane.prompt(&mut app, id, "try again");
        wait_until(&app, "the new session answers", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        assert_ne!(pane.agent_pid(&app), Some(crashed_pid));
    });
}

#[test]
fn no_request_reaches_the_server_while_offline() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &[]);

        pane.controller.update(&mut app, |controller, ctx| {
            let id = controller.start_new_conversation_for_request(ctx).id();
            let task_id = BlocklistAIHistoryModel::as_ref(ctx)
                .conversation(&id)
                .unwrap()
                .get_root_task_id()
                .clone();
            let scope = ResolvedTeamScope::from_scope(&controller.team_context(ctx));
            let request = RequestInput::for_task(
                Vec::new(),
                task_id,
                &controller.active_session,
                None,
                id,
                controller.terminal_surface_id,
                &scope,
                ctx,
            );

            let sent =
                controller.send_request_input(request, None, RecoveryBudget::fresh(), false, ctx);

            assert!(sent.is_err());
            assert!(!controller.has_active_stream_for_conversation(id, ctx));
            assert_eq!(
                BlocklistAIHistoryModel::as_ref(ctx)
                    .conversation(&id)
                    .unwrap()
                    .exchange_count(),
                0
            );
        });
        assert_eq!(pane.emitted(), []);
    });
}

#[test]
fn enter_allows_once_and_ctrl_c_rejects_from_the_prompt_at_the_end_of_the_conversation() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--ask-permission"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        let pid = pane.wait_for_agent_pid(&app).await;

        let prompt = pane
            .wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        app.read(|ctx| {
            let (_, shown_in) = pane.current_request(ctx, id).unwrap();
            assert_eq!(Some(shown_in), latest_exchange(ctx, id));
            assert_eq!(status(ctx, id), blocked_on("echo probe"));
        });
        pane.press(&mut app, &prompt, "enter");
        app.read(|ctx| {
            assert_eq!(status(ctx, id), ConversationStatus::InProgress);
            assert!(pane.shown_prompts(ctx).is_empty());
        });

        let prompt = pane.wait_for_prompt(&app, id, is_edit_of_notes).await;
        app.read(|ctx| {
            let (_, shown_in) = pane.current_request(ctx, id).unwrap();
            assert_eq!(Some(shown_in), latest_exchange(ctx, id));
            assert_eq!(status(ctx, id), blocked_on("notes.txt"));
        });
        pane.press(&mut app, &prompt, "ctrl-c");
        app.read(|ctx| assert!(pane.shown_prompts(ctx).is_empty()));

        // The agent is told to cancel rather than sent the rejection, and ends the turn as it
        // would on a rejection.
        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&"agent: permission call_1: once".to_owned()),
                "{transcript:#?}"
            );
            assert!(
                transcript.contains(&"agent: permission call_2: cancelled".to_owned()),
                "{transcript:#?}"
            );
            assert!(!transcript.contains(&"agent: Done.".to_owned()));
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
            assert!(pane.shown_prompts(ctx).is_empty());
            assert!(
                !pane.ran_in_pane(ctx, "echo probe"),
                "the agent runs what it was allowed to, not the pane"
            );
        });
        assert!(is_running(pid), "the session stays up for a follow-up");
    });
}

#[test]
fn a_number_key_or_a_click_answers_with_the_option_it_picks() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--ask-permission"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        let prompt = pane
            .wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        pane.press(&mut app, &prompt, "2");
        let prompt = pane.wait_for_prompt(&app, id, is_edit_of_notes).await;
        pane.click_option(&mut app, &prompt, 0);

        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&"agent: permission call_1: always".to_owned()),
                "{transcript:#?}"
            );
            assert!(
                transcript.contains(&"agent: permission call_2: once".to_owned()),
                "{transcript:#?}"
            );
            assert!(!pane.ran_in_pane(ctx, "echo probe"));
        });
    });
}

#[test]
fn a_second_request_waits_until_the_first_is_answered() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--ask-permission", "--concurrent-asks"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);

        let first = pane
            .wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        wait_until(&app, "the second request arrives", |ctx| {
            pane.waiting_requests(ctx, id) == 2
        })
        .await;
        app.read(|ctx| {
            assert_eq!(
                pane.shown_prompts(ctx).len(),
                1,
                "one request is asked at a time"
            );
            assert_eq!(status(ctx, id), blocked_on("echo probe"));
        });

        pane.press(&mut app, &first, "1");
        app.read(|ctx| assert!(status(ctx, id).is_blocked(), "still waiting on the user"));
        let second = pane
            .wait_for_prompt(&app, id, is_command("echo second"))
            .await;
        pane.press(&mut app, &second, "2");
        let edit = pane.wait_for_prompt(&app, id, is_edit_of_notes).await;
        pane.press(&mut app, &edit, "1");

        wait_until(&app, "the turn ends", |ctx| {
            status(ctx, id) == ConversationStatus::Success
        })
        .await;
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&"agent: permission call_1: once".to_owned()),
                "{transcript:#?}"
            );
            assert!(
                transcript.contains(&"agent: permission call_5: always".to_owned()),
                "{transcript:#?}"
            );
        });
    });
}

#[test]
fn stopping_the_turn_while_a_permission_request_waits_answers_it_cancelled() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = Pane::new(&mut app, &["--ask-permission"]);
        let id = pane.prompt_new_conversation(&mut app, PROMPT);
        pane.wait_for_prompt(&app, id, is_command("echo probe"))
            .await;
        let pid = pane.wait_for_agent_pid(&app).await;

        pane.press_stop(&mut app);

        wait_until(&app, "the turn is cancelled", |ctx| {
            status(ctx, id) == ConversationStatus::Cancelled
        })
        .await;
        wait_until(&app, "the prompt goes away", |ctx| {
            pane.shown_prompts(ctx).is_empty()
        })
        .await;
        app.read(|ctx| {
            let transcript = transcript(ctx, id);
            assert!(
                transcript.contains(&"agent: permission call_1: cancelled".to_owned()),
                "{transcript:#?}"
            );
            assert!(!transcript.contains(&"agent: Done.".to_owned()));
            assert_eq!(
                exchange_cancel_reasons(ctx, id),
                [CancellationReason::ManuallyCancelled]
            );
            assert_eq!(pane.current_request(ctx, id), None);
            assert!(!pane.ran_in_pane(ctx, "echo probe"));
        });
        assert!(
            pane.emitted()
                .contains(&Emitted::FinishedReceivingOutput(id))
        );
        assert!(is_running(pid), "the session stays up for a follow-up");
    });
}
