use std::collections::HashSet;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::{iter, slice};

use tempfile::TempDir;

use super::{needs_approval, placed, roots};
use crate::ai::paths::host_native_absolute_path;

/// A home directory holding a project and a credentials directory, next to a directory outside
/// the home directory:
///
/// ```text
/// home/project/src/main.rs
/// home/project/README.md
/// home/project/link_out -> home/.ssh
/// home/project/key -> home/.ssh/id_rsa
/// home/project/dangling -> home/.ssh/future_key
/// home/project/loop -> home/project/loop
/// home/.ssh/id_rsa
/// home/notes.txt
/// outside/file.txt
/// outside/link_in -> home/project/src
/// ```
struct Tree {
    dir: TempDir,
    /// The temporary directory with symlinks resolved; on macOS it differs from `dir.path()`.
    root: PathBuf,
}

impl Tree {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let root = std::fs::canonicalize(dir.path()).expect("the directory has a real path");
        for directory in ["home/project/src", "home/.ssh", "outside"] {
            std::fs::create_dir_all(root.join(directory)).unwrap();
        }
        for file in [
            "home/project/src/main.rs",
            "home/project/README.md",
            "home/.ssh/id_rsa",
            "home/notes.txt",
            "outside/file.txt",
        ] {
            std::fs::write(root.join(file), "").unwrap();
        }
        symlink(root.join("home/.ssh"), root.join("home/project/link_out")).unwrap();
        symlink(root.join("home/.ssh/id_rsa"), root.join("home/project/key")).unwrap();
        symlink(root.join("home/project/src"), root.join("outside/link_in")).unwrap();
        symlink(
            root.join("home/.ssh/future_key"),
            root.join("home/project/dangling"),
        )
        .unwrap();
        symlink(
            root.join("home/project/loop"),
            root.join("home/project/loop"),
        )
        .unwrap();
        Self { dir, root }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }
}

/// One call of [`needs_approval`] with the [`roots`] of a session. The home directory is the
/// tree's unless the case says otherwise.
struct Case {
    name: &'static str,
    paths: Vec<PathBuf>,
    working_directory: Option<PathBuf>,
    git_root: Option<PathBuf>,
    home: Option<PathBuf>,
    /// The directory allowlist as stored.
    allowlist: Vec<PathBuf>,
    /// Where the paths read earlier in the conversation resolved when they were read.
    approved: HashSet<PathBuf>,
    asks: bool,
}

impl Case {
    fn new(name: &'static str, tree: &Tree, paths: &[&str], asks: bool) -> Self {
        Self {
            name,
            paths: paths.iter().map(|path| tree.path(path)).collect(),
            working_directory: Some(tree.path("home/project")),
            git_root: None,
            home: Some(tree.path("home")),
            allowlist: Vec::new(),
            approved: HashSet::new(),
            asks,
        }
    }

    fn with_allowlist(mut self, allowlist: Vec<PathBuf>) -> Self {
        self.allowlist = allowlist;
        self
    }

    fn in_directory(mut self, working_directory: Option<PathBuf>) -> Self {
        self.working_directory = working_directory;
        self
    }

    fn with_git_root(mut self, git_root: PathBuf) -> Self {
        self.git_root = Some(git_root);
        self
    }

    fn with_paths(mut self, paths: Vec<PathBuf>) -> Self {
        self.paths = paths;
        self
    }

    /// Marks `paths` as read earlier, where they resolve now.
    fn with_approved(mut self, paths: Vec<PathBuf>) -> Self {
        self.approved = paths.iter().filter_map(|path| placed(path)).collect();
        self
    }
}

/// The name and outcome of every case whose outcome differs from what it expects.
fn mismatches(cases: Vec<Case>) -> Vec<String> {
    cases
        .into_iter()
        .filter_map(|case| {
            let roots = roots(
                case.working_directory.as_deref(),
                case.git_root.as_deref(),
                case.home.as_deref(),
                &case.allowlist,
            );
            let asks = needs_approval(&case.paths, &roots, Some(&case.approved));
            (asks != case.asks).then(|| format!("{}: asks = {asks}", case.name))
        })
        .collect()
}

/// The path the executors check for `path` as the model wrote it, in a session in `cwd`.
fn as_the_executors_resolve(path: &str, cwd: &Path) -> PathBuf {
    PathBuf::from(host_native_absolute_path(
        path,
        &None,
        &Some(cwd.display().to_string()),
    ))
}

#[test]
fn the_working_directory_is_read_without_asking_and_the_rest_asks() {
    let tree = Tree::new();
    let project = tree.path("home/project");
    let cases = vec![
        Case::new("a file in it", &tree, &["home/project/src/main.rs"], false),
        Case::new("the directory itself", &tree, &["home/project"], false),
        Case::new(
            "a file that does not exist yet",
            &tree,
            &["home/project/new/dir/file.rs"],
            false,
        ),
        Case::new("a file outside", &tree, &["home/.ssh/id_rsa"], true),
        Case::new("the parent directory", &tree, &["home"], true),
        Case::new(
            "a sibling whose name extends its name",
            &tree,
            &["home/project-other/file.rs"],
            true,
        ),
        Case::new("the file system root", &tree, &[], true).with_paths(vec![PathBuf::from("/")]),
        Case::new(
            "`..` that the executors normalize back inside",
            &tree,
            &[],
            false,
        )
        .with_paths(vec![as_the_executors_resolve("src/../README.md", &project)]),
        Case::new("`..` that the executors normalize out", &tree, &[], true).with_paths(vec![
            as_the_executors_resolve("src/../../.ssh/id_rsa", &project),
        ]),
        Case::new("a `..` component left in the path", &tree, &[], true)
            .with_paths(vec![project.join("src/../../.ssh/id_rsa")]),
        Case::new(
            "a `..` component after a missing directory",
            &tree,
            &[],
            true,
        )
        .with_paths(vec![project.join("missing/../../.ssh/id_rsa")]),
        Case::new("a relative path", &tree, &[], true)
            .with_paths(vec![PathBuf::from("src/main.rs")]),
        Case::new("no paths", &tree, &[], false),
        Case::new(
            "several paths inside",
            &tree,
            &["home/project/src/main.rs", "home/project/README.md"],
            false,
        ),
        Case::new(
            "several paths with one outside",
            &tree,
            &["home/project/src/main.rs", "home/.ssh/id_rsa"],
            true,
        ),
        Case::new(
            "no working directory",
            &tree,
            &["home/project/src/main.rs"],
            true,
        )
        .in_directory(None),
        Case {
            home: None,
            ..Case::new(
                "no home directory to rule out",
                &tree,
                &["home/project/src/main.rs"],
                true,
            )
        },
    ];
    let mismatches = mismatches(cases);
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn paths_are_compared_once_symlinks_are_resolved() {
    let tree = Tree::new();
    // The working directory as a shell reports it, through the link the temporary directory
    // sits behind on macOS.
    let unresolved_project = tree.dir.path().join("home/project");
    let cases = vec![
        Case::new(
            "a link inside that points out, and a file through it",
            &tree,
            &["home/project/link_out/id_rsa"],
            true,
        ),
        Case::new(
            "a link inside that points out",
            &tree,
            &["home/project/link_out"],
            true,
        ),
        Case::new(
            "a link inside to a file outside",
            &tree,
            &["home/project/key"],
            true,
        ),
        Case::new(
            "a link outside that points in",
            &tree,
            &["outside/link_in/main.rs"],
            false,
        ),
        Case::new(
            "a working directory and a path both through a link",
            &tree,
            &[],
            false,
        )
        .in_directory(Some(unresolved_project.clone()))
        .with_paths(vec![unresolved_project.join("src/main.rs")]),
        Case::new(
            "a working directory through a link and a resolved path",
            &tree,
            &["home/project/src/main.rs"],
            false,
        )
        .in_directory(Some(unresolved_project)),
    ];
    let mismatches = mismatches(cases);
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

/// Where such a link leads is unknown: a dangling one may point anywhere once its target appears.
#[test]
fn a_link_that_does_not_resolve_is_outside() {
    let tree = Tree::new();
    let cases = vec![
        Case::new("a dangling link", &tree, &["home/project/dangling"], true),
        Case::new(
            "a path through a dangling link",
            &tree,
            &["home/project/dangling/key"],
            true,
        ),
        Case::new("a link to itself", &tree, &["home/project/loop"], true),
        Case::new(
            "a path through a link to itself",
            &tree,
            &["home/project/loop/file.rs"],
            true,
        ),
    ];
    let mismatches = mismatches(cases);
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn the_git_root_widens_the_workspace_unless_it_is_the_home_directory_or_above() {
    let tree = Tree::new();
    let cases = vec![
        Case::new(
            "the repository above the working directory",
            &tree,
            &["home/project/README.md"],
            false,
        )
        .in_directory(Some(tree.path("home/project/src")))
        .with_git_root(tree.path("home/project")),
        Case::new(
            "without a git root, only the working directory",
            &tree,
            &["home/project/README.md"],
            true,
        )
        .in_directory(Some(tree.path("home/project/src"))),
        Case::new(
            "a git root at home falls back to the working directory",
            &tree,
            &["home/project/src/main.rs"],
            false,
        )
        .with_git_root(tree.path("home")),
        Case::new(
            "a git root at home does not open the rest of home",
            &tree,
            &["home/.ssh/id_rsa"],
            true,
        )
        .with_git_root(tree.path("home")),
        Case::new(
            "a git root at home and a working directory at home",
            &tree,
            &["home/notes.txt"],
            true,
        )
        .in_directory(Some(tree.path("home")))
        .with_git_root(tree.path("home")),
        Case::new(
            "a working directory at home",
            &tree,
            &["home/project/src/main.rs"],
            true,
        )
        .in_directory(Some(tree.path("home"))),
        Case::new(
            "a working directory above home",
            &tree,
            &["outside/file.txt"],
            true,
        )
        .in_directory(Some(tree.root.clone())),
        Case::new(
            "the file system root as working directory",
            &tree,
            &["outside/file.txt"],
            true,
        )
        .in_directory(Some(PathBuf::from("/"))),
        Case::new(
            "a working directory outside home",
            &tree,
            &["outside/file.txt"],
            false,
        )
        .in_directory(Some(tree.path("outside"))),
    ];
    let mismatches = mismatches(cases);
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn files_read_earlier_in_the_conversation_are_not_asked_again() {
    let tree = Tree::new();
    let cases = vec![
        Case::new("a file read earlier", &tree, &["home/.ssh/id_rsa"], false)
            .with_approved(vec![tree.path("home/.ssh/id_rsa")]),
        Case::new(
            "a file under a place read earlier still asks",
            &tree,
            &["home/.ssh/id_rsa"],
            true,
        )
        .with_approved(vec![tree.path("home/.ssh")]),
        Case::new(
            "a place read earlier that is now a directory",
            &tree,
            &["home/.ssh"],
            true,
        )
        .with_approved(vec![tree.path("home/.ssh")]),
        Case::new(
            "a sibling of a file read earlier",
            &tree,
            &["home/.ssh/other"],
            true,
        )
        .with_approved(vec![tree.path("home/.ssh/id_rsa")]),
        Case::new(
            "a file read earlier through a link, read through it again",
            &tree,
            &["home/project/key"],
            false,
        )
        .with_approved(vec![tree.path("home/project/key")]),
        Case::new(
            "a file read earlier through a link, read by its own name",
            &tree,
            &["home/.ssh/id_rsa"],
            false,
        )
        .with_approved(vec![tree.path("home/project/key")]),
        Case::new(
            "a file approved through a link above it, read the same way",
            &tree,
            &[],
            false,
        )
        .with_paths(vec![tree.dir.path().join("outside/file.txt")])
        .with_approved(vec![tree.dir.path().join("outside/file.txt")]),
        Case::new(
            "an empty approved path covers nothing",
            &tree,
            &["home/.ssh/id_rsa"],
            true,
        )
        .with_approved(vec![PathBuf::new()]),
        Case::new(
            "a relative approved path covers nothing",
            &tree,
            &["home/.ssh/id_rsa"],
            true,
        )
        .with_approved(vec![PathBuf::from("../.ssh/id_rsa")]),
        Case::new(
            "approval applies without a workspace",
            &tree,
            &["home/.ssh/id_rsa"],
            false,
        )
        .in_directory(None)
        .with_approved(vec![tree.path("home/.ssh/id_rsa")]),
    ];
    let mismatches = mismatches(cases);
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn the_allowlist_is_read_without_asking_where_its_entries_lead() {
    let tree = Tree::new();
    let outside = vec![tree.path("outside")];
    let cases = vec![
        Case::new(
            "a file in an allowlisted directory outside the workspace",
            &tree,
            &["outside/file.txt"],
            false,
        )
        .with_allowlist(outside.clone()),
        Case::new(
            "the allowlisted directory itself",
            &tree,
            &["outside"],
            false,
        )
        .with_allowlist(outside.clone()),
        Case::new(
            "a file outside the workspace and the allowlist",
            &tree,
            &["home/.ssh/id_rsa"],
            true,
        )
        .with_allowlist(outside.clone()),
        Case::new(
            "one path in the workspace and one in the allowlist",
            &tree,
            &["home/project/src/main.rs", "outside/file.txt"],
            false,
        )
        .with_allowlist(outside.clone()),
        Case::new(
            "a link in an allowlisted directory that points out of it",
            &tree,
            &["outside/link_in/main.rs"],
            true,
        )
        .in_directory(None)
        .with_allowlist(outside.clone()),
        Case::new("`..` that leads back into the allowlist", &tree, &[], true)
            .with_paths(vec![tree.path("outside/../outside/file.txt")])
            .with_allowlist(outside.clone()),
        Case::new(
            "an entry that is a link counts as where it leads",
            &tree,
            &["home/.ssh/id_rsa"],
            false,
        )
        .with_allowlist(vec![tree.path("home/project/link_out")]),
        Case::new(
            "a relative entry is not a root, even one that leads to the file system root",
            &tree,
            &["outside/file.txt"],
            true,
        )
        .in_directory(None)
        .with_allowlist(vec![iter::repeat_n("..", 64).collect()]),
        Case::new(
            "an entry with a `..` component is not a root",
            &tree,
            &["outside/file.txt"],
            true,
        )
        .in_directory(None)
        .with_allowlist(vec![tree.path("home/../outside")]),
    ];
    let mismatches = mismatches(cases);
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

/// An entry is looked up at each read, so a link listed in it may have been pointed elsewhere since
/// the user listed it.
#[test]
fn an_allowlist_entry_counts_only_as_a_directory_that_does_not_open_home_unless_named() {
    let tree = Tree::new();
    let to_home = tree.path("outside/to_home");
    let to_root = tree.path("outside/to_root");
    symlink(tree.path("home"), &to_home).unwrap();
    symlink("/", &to_root).unwrap();
    let cases = vec![
        Case::new(
            "an entry that is a file",
            &tree,
            &["outside/file.txt"],
            true,
        )
        .with_allowlist(vec![tree.path("outside/file.txt")]),
        Case::new(
            "an entry that does not exist",
            &tree,
            &["outside/missing/new.txt"],
            true,
        )
        .with_allowlist(vec![tree.path("outside/missing")]),
        Case::new(
            "a link to the home directory",
            &tree,
            &["home/notes.txt"],
            true,
        )
        .with_allowlist(vec![to_home]),
        Case::new(
            "a link to the file system root",
            &tree,
            &["outside/file.txt"],
            true,
        )
        .with_allowlist(vec![to_root]),
        Case::new(
            "the home directory as written",
            &tree,
            &["home/notes.txt"],
            false,
        )
        .with_allowlist(vec![tree.path("home")]),
        Case::new(
            "an ancestor of the home directory as written",
            &tree,
            &["outside/file.txt"],
            false,
        )
        .with_allowlist(vec![tree.root.clone()]),
        Case::new(
            "the file system root as written",
            &tree,
            &["outside/file.txt"],
            false,
        )
        .with_allowlist(vec![PathBuf::from("/")]),
        Case {
            home: None,
            ..Case::new(
                "without a home directory, an entry as written",
                &tree,
                &["outside/file.txt"],
                false,
            )
            .with_allowlist(vec![tree.path("outside")])
        },
        Case {
            home: None,
            ..Case::new(
                "without a home directory, a link",
                &tree,
                &["home/project/src/main.rs"],
                true,
            )
            .with_allowlist(vec![tree.path("outside/link_in")])
        },
    ]
    .into_iter()
    .map(|case| case.in_directory(None))
    .collect();
    let mismatches = mismatches(cases);
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn an_allowlist_entry_that_leads_nowhere_is_not_a_root() {
    let tree = Tree::new();
    for entry in [
        PathBuf::new(),
        tree.path("home/project/dangling"),
        tree.path("home/project/loop"),
    ] {
        let roots = roots(
            None,
            None,
            Some(&tree.path("home")),
            slice::from_ref(&entry),
        );
        assert!(roots.is_empty(), "{entry:?}: {roots:?}");
    }
}

/// On a case-insensitive volume a path in other letter case names the same file, and resolving it
/// yields the case on disk.
#[test]
fn letter_case_does_not_move_a_path_across_the_boundary_on_a_case_insensitive_volume() {
    let tree = Tree::new();
    if !tree.path("HOME").exists() {
        eprintln!("The temporary directory is on a case-sensitive volume; nothing to check.");
        return;
    }
    let cases = vec![
        Case::new(
            "a file inside in other case",
            &tree,
            &["HOME/Project/SRC/main.rs"],
            false,
        ),
        Case::new(
            "a new file inside in other case",
            &tree,
            &["Home/PROJECT/new.rs"],
            false,
        ),
        Case::new(
            "a file outside in other case",
            &tree,
            &["HOME/.SSH/id_rsa"],
            true,
        ),
        Case::new(
            "a working directory in other case",
            &tree,
            &["home/project/src/main.rs"],
            false,
        )
        .in_directory(Some(tree.path("HOME/PROJECT"))),
        Case::new(
            "a home directory in other case still rules itself out",
            &tree,
            &["home/notes.txt"],
            true,
        )
        .in_directory(Some(tree.path("HOME"))),
        Case::new(
            "a file read earlier, read again in other case",
            &tree,
            &["HOME/.SSH/ID_RSA"],
            false,
        )
        .with_approved(vec![tree.path("home/.ssh/id_rsa")]),
        Case::new(
            "an allowlist entry in other case",
            &tree,
            &["outside/file.txt"],
            false,
        )
        .with_allowlist(vec![tree.path("OUTSIDE")]),
    ];
    let mismatches = mismatches(cases);
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}
