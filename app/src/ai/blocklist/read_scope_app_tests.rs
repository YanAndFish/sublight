//! Whether a read or search the agent asks for runs or waits on the user, through the real
//! executors of a logged-out pane with the default execution profile.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use ai::agent::FileLocations;
use ai::agent::action::{AIAgentActionType, ReadFilesRequest};
use ai::agent::action_result::{AIAgentActionResultType, ReadFilesResult};
use ai_types::{AIAgentActionId, TaskId};
use cloud_object_models::ActionPermission;
use repo_metadata::repositories::DetectedRepositories;
use warp_core::SessionId;
use warp_core::offline::override_offline;
use warp_server_auth::auth_state::AuthStateProvider;
use warp_util::standardized_path::StandardizedPath;
use warpui::{App, ModelHandle, SingletonEntity as _};

use crate::ai::agent::{AIAgentAction, CancellationReason};
use crate::ai::blocklist::BlocklistAIActionModel;
use crate::ai::blocklist::hooks::test_utils::{
    HookTestApp, action_model, hook_test_app, set_working_directory, settle,
};
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::terminal::model::session::{BootstrapSessionType, SessionInfo};

struct Pane {
    harness: HookTestApp,
    actions: ModelHandle<BlocklistAIActionModel>,
}

/// A pane whose user has no account, as in Sublight, with a conversation open. Its session has no
/// shell, so a search that is allowed fails at once instead of running.
fn logged_out_pane(app: &mut App) -> Pane {
    let harness = hook_test_app(app);
    app.read(|ctx| {
        let auth = AuthStateProvider::as_ref(ctx).get();
        auth.set_user(None);
        auth.set_credentials(None);
    });
    let actions = action_model(app, &harness);
    Pane { harness, actions }
}

fn set_read_files(app: &mut App, pane: &Pane, permission: ActionPermission) {
    let terminal_id = pane.harness.terminal_view_id;
    AIExecutionProfilesModel::handle(&*app).update(app, |profiles, ctx| {
        profiles.set_read_files(
            profiles.active_profile(Some(terminal_id), ctx).id(),
            &permission,
            ctx,
        );
    });
}

fn add_to_allowlist(app: &mut App, pane: &Pane, directory: &Path) {
    let terminal_id = pane.harness.terminal_view_id;
    AIExecutionProfilesModel::handle(&*app).update(app, |profiles, ctx| {
        profiles.add_to_directory_allowlist(
            profiles.active_profile(Some(terminal_id), ctx).id(),
            &directory.to_path_buf(),
            ctx,
        );
    });
}

fn read_files_level(app: &App, pane: &Pane) -> ActionPermission {
    let terminal_id = pane.harness.terminal_view_id;
    app.read(|ctx| {
        AIExecutionProfilesModel::as_ref(ctx)
            .active_profile(Some(terminal_id), ctx)
            .data()
            .read_files
    })
}

fn action(id: &str, action: AIAgentActionType) -> AIAgentAction {
    AIAgentAction {
        id: AIAgentActionId::from(id.to_owned()),
        task_id: TaskId::new("task".to_owned()),
        requires_result: true,
        action,
    }
}

fn read(id: &str, paths: &[&Path]) -> AIAgentAction {
    action(
        id,
        AIAgentActionType::ReadFiles(ReadFilesRequest {
            locations: paths
                .iter()
                .map(|path| FileLocations {
                    name: path.display().to_string(),
                    lines: Vec::new(),
                })
                .collect(),
        }),
    )
}

fn grep(id: &str, path: &Path) -> AIAgentAction {
    action(
        id,
        AIAgentActionType::Grep {
            queries: vec!["needle".to_owned()],
            path: path.display().to_string(),
        },
    )
}

fn file_glob(id: &str, search_dir: Option<&Path>) -> AIAgentAction {
    action(
        id,
        AIAgentActionType::FileGlobV2 {
            patterns: vec!["*.txt".to_owned()],
            search_dir: search_dir.map(|dir| dir.display().to_string()),
        },
    )
}

/// A file glob of `patterns` in the working directory.
fn glob(id: &str, patterns: &[&str]) -> AIAgentAction {
    action(
        id,
        AIAgentActionType::FileGlobV2 {
            patterns: patterns
                .iter()
                .map(|pattern| (*pattern).to_owned())
                .collect(),
            search_dir: None,
        },
    )
}

#[derive(Debug, PartialEq)]
enum Outcome {
    /// It ran without a card and has a result.
    Ran,
    /// It waits on the user's approval.
    Asked,
}

/// [`queue_until_decided`], then cancels an action that waits, as the card's Cancel button does: a
/// later action would otherwise queue behind it.
async fn outcome(app: &mut App, pane: &Pane, action: AIAgentAction) -> Outcome {
    let action_id = action.id.clone();
    let outcome = queue_until_decided(app, pane, action).await;
    if outcome == Outcome::Asked {
        let conversation_id = pane.harness.conversation_id;
        pane.actions.update(app, |actions, ctx| {
            actions.cancel_action_with_id(
                conversation_id,
                &action_id,
                CancellationReason::ManuallyCancelled,
                ctx,
            )
        });
    }
    outcome
}

/// Queues `action` and waits until it either waits on the user or has a result.
async fn queue_until_decided(app: &mut App, pane: &Pane, action: AIAgentAction) -> Outcome {
    let action_id = action.id.clone();
    let conversation_id = pane.harness.conversation_id;
    pane.actions.update(app, |actions, ctx| {
        actions.queue_actions(vec![action], conversation_id, ctx)
    });
    let decided = |app: &mut App| {
        pane.actions.read(app, |actions, _| {
            if actions
                .get_action_status(&action_id)
                .is_some_and(|status| status.is_blocked())
            {
                Some(Outcome::Asked)
            } else {
                actions.get_action_result(&action_id).map(|_| Outcome::Ran)
            }
        })
    };
    settle(app, |app| decided(app).is_some()).await;
    decided(app).expect("settled")
}

/// Approves the read `action_id` waiting on the user and waits for its result.
async fn approve(app: &mut App, pane: &Pane, action_id: &str) -> AIAgentActionResultType {
    let action_id = AIAgentActionId::from(action_id.to_owned());
    let conversation_id = pane.harness.conversation_id;
    pane.actions.update(app, |actions, ctx| {
        actions.execute_action(&action_id, conversation_id, ctx)
    });
    settle(app, |app| {
        pane.actions.read(app, |actions, _| {
            actions.get_action_result(&action_id).is_some()
        })
    })
    .await;
    pane.actions.read(app, |actions, _| {
        actions
            .get_action_result(&action_id)
            .expect("the read finished")
            .result
            .clone()
    })
}

/// A new directory with one text file, by its real path.
fn directory_with_file(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let root = std::fs::canonicalize(dir.path()).expect("the directory has a real path");
    std::fs::write(root.join(name), "hello\n").unwrap();
    (dir, root)
}

#[test]
fn offline_a_read_in_the_working_directory_runs_and_one_outside_waits() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        assert_eq!(
            read_files_level(&app, &pane),
            ActionPermission::AgentDecides
        );
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_other_dir, other) = directory_with_file("secret.txt");
        set_working_directory(&mut app, &pane.harness, &project);

        let inside = project.join("notes.txt");
        assert_eq!(
            outcome(&mut app, &pane, read("inside", &[&inside])).await,
            Outcome::Ran
        );
        let result = pane.actions.read(&app, |actions, _| {
            actions
                .get_action_result(&AIAgentActionId::from("inside".to_owned()))
                .map(|result| result.result.clone())
        });
        assert!(
            matches!(
                &result,
                Some(AIAgentActionResultType::ReadFiles(ReadFilesResult::Success { files, .. }))
                    if files.len() == 1
            ),
            "{result:?}"
        );

        let outside = other.join("secret.txt");
        assert_eq!(
            outcome(&mut app, &pane, read("outside", &[&outside])).await,
            Outcome::Asked
        );
        assert_eq!(
            outcome(&mut app, &pane, read("mixed", &[&inside, &outside])).await,
            Outcome::Asked
        );
    });
}

#[test]
fn offline_searches_run_in_the_working_directory_and_wait_outside_it() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_parent_dir, parent) = directory_with_file("above.txt");
        let project = parent.join("project");
        std::fs::create_dir(&project).unwrap();
        let (_other_dir, other) = directory_with_file("secret.txt");
        set_working_directory(&mut app, &pane.harness, &project);

        assert_eq!(
            outcome(&mut app, &pane, grep("grep_inside", &project)).await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(&mut app, &pane, grep("grep_outside", &other)).await,
            Outcome::Asked
        );
        assert_eq!(
            outcome(&mut app, &pane, file_glob("glob_default", None)).await,
            Outcome::Ran,
            "a search without a directory searches the working directory"
        );
        assert_eq!(
            outcome(&mut app, &pane, file_glob("glob_parent", Some(&parent))).await,
            Outcome::Asked
        );
    });
}

#[test]
fn offline_a_search_of_root_waits_even_in_a_directory_outside_home() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        set_working_directory(&mut app, &pane.harness, &project);

        assert_eq!(
            outcome(
                &mut app,
                &pane,
                file_glob("glob_root", Some(Path::new("/")))
            )
            .await,
            Outcome::Asked
        );
        if let Some(home) = dirs::home_dir() {
            assert_eq!(
                outcome(&mut app, &pane, grep("grep_home", &home)).await,
                Outcome::Asked
            );
        }
    });
}

/// The search joins each pattern to its directory, so a pattern decides what it lists as much as
/// the directory does.
#[test]
fn offline_a_search_whose_pattern_leads_out_of_the_working_directory_waits() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_parent_dir, parent) = directory_with_file("above.txt");
        let project = parent.join("project");
        std::fs::create_dir(&project).unwrap();
        set_working_directory(&mut app, &pane.harness, &project);
        let absolute = parent.join("above.txt").display().to_string();

        assert_eq!(
            outcome(&mut app, &pane, glob("file_names", &["*.txt"])).await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(&mut app, &pane, glob("parent", &[".."])).await,
            Outcome::Asked
        );
        assert_eq!(
            outcome(&mut app, &pane, glob("into_parent", &["*.txt", "../*.txt"])).await,
            Outcome::Asked
        );
        assert_eq!(
            outcome(&mut app, &pane, glob("absolute", &[&absolute])).await,
            Outcome::Asked
        );
    });
}

#[test]
fn offline_a_session_in_the_home_directory_asks_for_every_read() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let home = dirs::home_dir().expect("a home directory");
        set_working_directory(&mut app, &pane.harness, &home);

        let missing = home.join("sublight-read-scope-test-does-not-exist.txt");
        assert_eq!(
            outcome(&mut app, &pane, read("in_home", &[&missing])).await,
            Outcome::Asked
        );
    });
}

#[test]
fn offline_the_repository_above_the_working_directory_is_read_without_asking() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_repo_dir, repo) = directory_with_file("README.md");
        let subdirectory = repo.join("src");
        std::fs::create_dir(&subdirectory).unwrap();
        DetectedRepositories::handle(&app).update(&mut app, |repositories, _| {
            repositories.insert_test_repo_root(
                StandardizedPath::from_local_canonicalized(&repo).expect("a real path"),
            );
        });
        set_working_directory(&mut app, &pane.harness, &subdirectory);

        assert_eq!(
            outcome(&mut app, &pane, read("readme", &[&repo.join("README.md")])).await,
            Outcome::Ran
        );
    });
}

#[test]
fn offline_a_file_approved_once_is_not_asked_again() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_other_dir, other) = directory_with_file("config.txt");
        std::fs::write(other.join("sibling.txt"), "").unwrap();
        set_working_directory(&mut app, &pane.harness, &project);
        let config = other.join("config.txt");

        assert_eq!(
            queue_until_decided(&mut app, &pane, read("first", &[&config])).await,
            Outcome::Asked
        );
        let result = approve(&mut app, &pane, "first").await;
        assert!(
            matches!(
                &result,
                AIAgentActionResultType::ReadFiles(ReadFilesResult::Success { .. })
            ),
            "{result:?}"
        );

        assert_eq!(
            outcome(&mut app, &pane, read("again", &[&config])).await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("sibling", &[&other.join("sibling.txt")])
            )
            .await,
            Outcome::Asked
        );
    });
}

/// A link whose target does not exist yet may point anywhere once the target appears.
#[test]
fn offline_a_dangling_link_asks_and_still_asks_once_its_target_appears() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_other_dir, other) = directory_with_file("unrelated.txt");
        let target = other.join("future_key");
        let link = project.join("dangling");
        symlink(&target, &link).unwrap();
        set_working_directory(&mut app, &pane.harness, &project);

        assert_eq!(
            queue_until_decided(&mut app, &pane, read("first", &[&link])).await,
            Outcome::Asked
        );
        approve(&mut app, &pane, "first").await;
        std::fs::write(&target, "secret\n").unwrap();

        assert_eq!(
            outcome(&mut app, &pane, read("again", &[&link])).await,
            Outcome::Asked
        );
    });
}

/// An earlier read covers what the path led to then, not what it leads to now.
#[test]
fn offline_a_file_read_once_and_then_replaced_by_a_link_asks_for_what_the_link_reaches() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_other_dir, other) = directory_with_file("secret.txt");
        set_working_directory(&mut app, &pane.harness, &project);
        let notes = project.join("notes.txt");

        assert_eq!(
            outcome(&mut app, &pane, read("notes", &[&notes])).await,
            Outcome::Ran
        );
        std::fs::remove_file(&notes).unwrap();
        symlink(other.join("secret.txt"), &notes).unwrap();

        assert_eq!(
            outcome(&mut app, &pane, read("through_link", &[&notes])).await,
            Outcome::Asked
        );
    });
}

/// An earlier read covers the file it read, not a directory put in its place, which a search
/// would walk.
async fn assert_a_file_read_once_and_then_replaced_by_a_directory_asks_for_a_search(
    app: &mut App,
    level: ActionPermission,
) {
    let _offline = override_offline(true);
    let pane = logged_out_pane(app);
    let (_project_dir, project) = directory_with_file("notes.txt");
    let (_other_dir, other) = directory_with_file("config.txt");
    set_working_directory(app, &pane.harness, &project);
    set_read_files(app, &pane, level);
    let config = other.join("config.txt");

    assert_eq!(
        queue_until_decided(app, &pane, read("first", &[&config])).await,
        Outcome::Asked
    );
    approve(app, &pane, "first").await;
    assert_eq!(
        outcome(app, &pane, grep("grep_file", &config)).await,
        Outcome::Ran
    );

    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    std::fs::write(config.join("secret.txt"), "needle\n").unwrap();
    assert_eq!(
        outcome(app, &pane, grep("grep_directory", &config)).await,
        Outcome::Asked
    );
}

#[test]
fn offline_agent_decides_asks_to_search_a_directory_that_replaced_a_file_read_earlier() {
    App::test((), |mut app| async move {
        assert_a_file_read_once_and_then_replaced_by_a_directory_asks_for_a_search(
            &mut app,
            ActionPermission::AgentDecides,
        )
        .await;
    });
}

#[test]
fn offline_always_ask_asks_to_search_a_directory_that_replaced_a_file_read_earlier() {
    App::test((), |mut app| async move {
        assert_a_file_read_once_and_then_replaced_by_a_directory_asks_for_a_search(
            &mut app,
            ActionPermission::AlwaysAsk,
        )
        .await;
    });
}

/// Approving a read of a directory, which fails, must not open what lies under it.
async fn assert_a_file_under_a_directory_approved_earlier_asks(
    app: &mut App,
    level: ActionPermission,
) {
    let _offline = override_offline(true);
    let pane = logged_out_pane(app);
    let (_project_dir, project) = directory_with_file("notes.txt");
    let (_approved_dir, approved) = directory_with_file("listed.txt");
    set_working_directory(app, &pane.harness, &project);
    set_read_files(app, &pane, level);

    assert_eq!(
        queue_until_decided(app, &pane, read("directory", &[&approved])).await,
        Outcome::Asked
    );
    approve(app, &pane, "directory").await;

    assert_eq!(
        outcome(app, &pane, read("listed", &[&approved.join("listed.txt")])).await,
        Outcome::Asked
    );
}

#[test]
fn offline_agent_decides_asks_for_a_file_under_a_directory_approved_earlier() {
    App::test((), |mut app| async move {
        assert_a_file_under_a_directory_approved_earlier_asks(
            &mut app,
            ActionPermission::AgentDecides,
        )
        .await;
    });
}

#[test]
fn offline_always_ask_asks_for_a_file_under_a_directory_approved_earlier() {
    App::test((), |mut app| async move {
        assert_a_file_under_a_directory_approved_earlier_asks(
            &mut app,
            ActionPermission::AlwaysAsk,
        )
        .await;
    });
}

async fn assert_a_link_out_of_an_allowlisted_directory_asks(
    app: &mut App,
    level: ActionPermission,
) {
    let _offline = override_offline(true);
    let pane = logged_out_pane(app);
    let (_project_dir, project) = directory_with_file("notes.txt");
    let (_listed_dir, listed) = directory_with_file("listed.txt");
    let (_secret_dir, secret) = directory_with_file("secret.txt");
    symlink(&secret, listed.join("link_out")).unwrap();
    set_working_directory(app, &pane.harness, &project);
    set_read_files(app, &pane, level);
    add_to_allowlist(app, &pane, &listed);

    assert_eq!(
        outcome(app, &pane, read("listed", &[&listed.join("listed.txt")])).await,
        Outcome::Ran
    );
    assert_eq!(
        outcome(
            app,
            &pane,
            read("through_link", &[&listed.join("link_out/secret.txt")])
        )
        .await,
        Outcome::Asked
    );
}

#[test]
fn offline_agent_decides_asks_for_a_link_out_of_an_allowlisted_directory() {
    App::test((), |mut app| async move {
        assert_a_link_out_of_an_allowlisted_directory_asks(
            &mut app,
            ActionPermission::AgentDecides,
        )
        .await;
    });
}

#[test]
fn offline_always_ask_asks_for_a_link_out_of_an_allowlisted_directory() {
    App::test((), |mut app| async move {
        assert_a_link_out_of_an_allowlisted_directory_asks(&mut app, ActionPermission::AlwaysAsk)
            .await;
    });
}

#[test]
fn offline_agent_decides_reads_and_searches_an_allowlisted_directory_without_asking() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_listed_dir, listed) = directory_with_file("listed.txt");
        let (_other_dir, other) = directory_with_file("secret.txt");
        set_working_directory(&mut app, &pane.harness, &project);
        add_to_allowlist(&mut app, &pane, &listed);

        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("listed", &[&listed.join("listed.txt")])
            )
            .await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(&mut app, &pane, grep("grep_listed", &listed)).await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(&mut app, &pane, file_glob("glob_listed", Some(&listed))).await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("outside", &[&other.join("secret.txt")])
            )
            .await,
            Outcome::Asked
        );
    });
}

/// Each read names its own file, since a file read once is not asked again whatever the allowlist.
#[test]
fn offline_an_allowlist_entry_that_is_a_link_counts_as_where_it_leads() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_listed_dir, listed) = directory_with_file("by_target.txt");
        for file in ["by_entry.txt", "always_ask.txt"] {
            std::fs::write(listed.join(file), "").unwrap();
        }
        let (_links_dir, links) = directory_with_file("unrelated.txt");
        let entry = links.join("entry");
        symlink(&listed, &entry).unwrap();
        set_working_directory(&mut app, &pane.harness, &project);
        add_to_allowlist(&mut app, &pane, &entry);

        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("by_target", &[&listed.join("by_target.txt")])
            )
            .await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("by_entry", &[&entry.join("by_entry.txt")])
            )
            .await,
            Outcome::Ran
        );

        set_read_files(&mut app, &pane, ActionPermission::AlwaysAsk);
        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("always_ask", &[&entry.join("always_ask.txt")])
            )
            .await,
            Outcome::Ran
        );
    });
}

/// A listed link may have been pointed at the file system root or the home directory since the user
/// listed it.
async fn assert_an_allowlisted_link_to_root_or_home_opens_nothing(
    app: &mut App,
    level: ActionPermission,
) {
    let _offline = override_offline(true);
    let pane = logged_out_pane(app);
    let home = dirs::home_dir().expect("a home directory");
    let (_project_dir, project) = directory_with_file("notes.txt");
    let (_secret_dir, secret) = directory_with_file("secret.txt");
    let (_links_dir, links) = directory_with_file("unrelated.txt");
    let to_root = links.join("to_root");
    let to_home = links.join("to_home");
    symlink("/", &to_root).unwrap();
    symlink(&home, &to_home).unwrap();
    set_working_directory(app, &pane.harness, &project);
    set_read_files(app, &pane, level);
    add_to_allowlist(app, &pane, &to_root);
    add_to_allowlist(app, &pane, &to_home);

    let secret = secret.join("secret.txt");
    let in_home = "sublight-read-scope-test-does-not-exist.txt";
    let reads = [
        ("by_name", secret.clone()),
        (
            "through_root",
            to_root.join(secret.strip_prefix("/").expect("an absolute path")),
        ),
        ("home_by_name", home.join(in_home)),
        ("through_home", to_home.join(in_home)),
    ];
    for (id, path) in reads {
        assert_eq!(
            outcome(app, &pane, read(id, &[&path])).await,
            Outcome::Asked,
            "{id}"
        );
    }
}

#[test]
fn offline_agent_decides_asks_through_an_allowlisted_link_to_root_or_home() {
    App::test((), |mut app| async move {
        assert_an_allowlisted_link_to_root_or_home_opens_nothing(
            &mut app,
            ActionPermission::AgentDecides,
        )
        .await;
    });
}

#[test]
fn offline_always_ask_asks_through_an_allowlisted_link_to_root_or_home() {
    App::test((), |mut app| async move {
        assert_an_allowlisted_link_to_root_or_home_opens_nothing(
            &mut app,
            ActionPermission::AlwaysAsk,
        )
        .await;
    });
}

/// Each read names its own file, since a file read once is not asked again whatever the allowlist.
#[test]
fn offline_an_allowlist_entry_that_names_the_file_system_root_opens_it() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_other_dir, other) = directory_with_file("agent_decides.txt");
        std::fs::write(other.join("always_ask.txt"), "").unwrap();
        set_working_directory(&mut app, &pane.harness, &project);
        add_to_allowlist(&mut app, &pane, Path::new("/"));

        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("agent_decides", &[&other.join("agent_decides.txt")])
            )
            .await,
            Outcome::Ran
        );
        set_read_files(&mut app, &pane, ActionPermission::AlwaysAsk);
        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("always_ask", &[&other.join("always_ask.txt")])
            )
            .await,
            Outcome::Ran
        );
    });
}

/// Upstream matches an allowlist entry by name, and every path starts with the empty one.
#[test]
fn offline_always_ask_asks_under_an_empty_allowlist_entry() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_other_dir, other) = directory_with_file("secret.txt");
        set_working_directory(&mut app, &pane.harness, &project);
        set_read_files(&mut app, &pane, ActionPermission::AlwaysAsk);
        add_to_allowlist(&mut app, &pane, Path::new(""));

        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("outside", &[&other.join("secret.txt")])
            )
            .await,
            Outcome::Asked
        );
    });
}

/// The session has no working directory, so the read keeps the path as written.
#[test]
fn offline_always_ask_asks_for_a_path_that_leaves_its_allowlist_through_dot_dot() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_listed_dir, listed) = directory_with_file("listed.txt");
        let (_secret_dir, secret) = directory_with_file("secret.txt");
        set_read_files(&mut app, &pane, ActionPermission::AlwaysAsk);
        add_to_allowlist(&mut app, &pane, &listed);
        let secret_name = secret.file_name().expect("a directory name");
        let escape = listed.join("..").join(secret_name).join("secret.txt");

        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("listed", &[&listed.join("listed.txt")])
            )
            .await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(&mut app, &pane, read("escape", &[&escape])).await,
            Outcome::Asked
        );
        assert_eq!(
            outcome(
                &mut app,
                &pane,
                action(
                    "glob_escape",
                    AIAgentActionType::FileGlobV2 {
                        patterns: vec!["../*.txt".to_owned()],
                        search_dir: Some(listed.display().to_string()),
                    },
                )
            )
            .await,
            Outcome::Asked
        );
    });
}

/// Its paths name files on another machine, so neither the working directory, the allowlist, nor an
/// earlier approval can be placed on this one. A read of no files reads nothing there.
async fn assert_a_remote_session_asks_for_every_read(app: &mut App, level: ActionPermission) {
    let _offline = override_offline(true);
    let pane = logged_out_pane(app);
    let session_id = SessionId::from(7);
    pane.harness.sessions.update(app, |sessions, _| {
        sessions.register_session_for_test(
            SessionInfo::new_for_test()
                .with_id(session_id)
                .with_session_type(BootstrapSessionType::WarpifiedRemote),
        );
    });
    pane.harness.dispatcher.update(app, |dispatcher, _| {
        dispatcher.set_active_session_id(session_id);
    });
    let (_project_dir, project) = directory_with_file("notes.txt");
    set_working_directory(app, &pane.harness, &project);
    set_read_files(app, &pane, level);
    add_to_allowlist(app, &pane, &project);

    assert_eq!(
        outcome(app, &pane, read("inside", &[&project.join("notes.txt")])).await,
        Outcome::Asked
    );
    assert_eq!(
        outcome(app, &pane, grep("grep_inside", &project)).await,
        Outcome::Asked
    );
    assert_eq!(
        outcome(app, &pane, read("nothing", &[])).await,
        Outcome::Ran
    );
}

#[test]
fn offline_agent_decides_asks_for_every_read_in_a_remote_session() {
    App::test((), |mut app| async move {
        assert_a_remote_session_asks_for_every_read(&mut app, ActionPermission::AgentDecides).await;
    });
}

#[test]
fn offline_always_ask_asks_for_every_read_in_a_remote_session_even_one_the_allowlist_names() {
    App::test((), |mut app| async move {
        assert_a_remote_session_asks_for_every_read(&mut app, ActionPermission::AlwaysAsk).await;
    });
}

#[test]
fn offline_always_allow_still_reads_and_searches_outside() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_other_dir, other) = directory_with_file("secret.txt");
        set_working_directory(&mut app, &pane.harness, &project);
        set_read_files(&mut app, &pane, ActionPermission::AlwaysAllow);

        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("outside", &[&other.join("secret.txt")])
            )
            .await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(&mut app, &pane, grep("grep_outside", &other)).await,
            Outcome::Ran
        );
    });
}

#[test]
fn offline_always_ask_asks_outside_its_allowlist_even_in_the_working_directory() {
    App::test((), |mut app| async move {
        let _offline = override_offline(true);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_other_dir, other) = directory_with_file("listed.txt");
        set_working_directory(&mut app, &pane.harness, &project);
        set_read_files(&mut app, &pane, ActionPermission::AlwaysAsk);
        add_to_allowlist(&mut app, &pane, &other);

        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("inside", &[&project.join("notes.txt")])
            )
            .await,
            Outcome::Asked
        );
        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("listed", &[&other.join("listed.txt")])
            )
            .await,
            Outcome::Ran
        );
    });
}

#[test]
fn online_reads_and_searches_outside_the_working_directory_run_as_upstream() {
    App::test((), |mut app| async move {
        let _online = override_offline(false);
        let pane = logged_out_pane(&mut app);
        let (_project_dir, project) = directory_with_file("notes.txt");
        let (_other_dir, other) = directory_with_file("secret.txt");
        set_working_directory(&mut app, &pane.harness, &project);

        assert_eq!(
            outcome(
                &mut app,
                &pane,
                read("outside", &[&other.join("secret.txt")])
            )
            .await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(&mut app, &pane, grep("grep_outside", &other)).await,
            Outcome::Ran
        );
        assert_eq!(
            outcome(
                &mut app,
                &pane,
                file_glob("glob_root", Some(Path::new("/")))
            )
            .await,
            Outcome::Ran
        );
    });
}
