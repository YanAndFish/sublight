use std::collections::HashSet;
use std::fs;

use warp_core::execution_mode::ExecutionMode;
use warp_core::offline::override_offline;
use warpui::App;

use super::*;

const UPSTREAM_HOST: &str = "warp.dev";

fn resources_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources")
}

fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .expect("read a skill directory")
        .map(|entry| entry.expect("read a skill directory entry").path())
}

/// The ids of the shipped skills that are active in the GUI, with every feature that activates one
/// turned on in the build.
fn active_skills(offline: bool) -> HashSet<String> {
    FeatureFlag::FactoryMcp.set_enabled(true);
    FeatureFlag::WarpControlCli.set_enabled(true);
    let _mode = override_offline(offline);
    let catalog =
        futures::executor::block_on(BundledSkill::detect_in_resources_dir(resources_dir()));
    App::test((), |app| async move {
        app.add_singleton_model(|ctx| AppExecutionMode::new(ExecutionMode::App, false, ctx));
        app.read(|ctx| {
            entries(&resources_dir().join("bundled/skills"))
                .filter_map(|dir| Some(dir.file_name()?.to_str()?.to_owned()))
                .filter(|id| catalog.active_skill(id, ctx).is_some())
                .collect()
        })
    })
}

fn files_under(path: PathBuf) -> Vec<PathBuf> {
    if path.is_dir() {
        entries(&path).flat_map(files_under).collect()
    } else {
        vec![path]
    }
}

#[test]
fn offline_skills_of_the_upstream_cloud_are_not_active() {
    let cloud_skills = ["factory-files", "factory-mcp", "oz-platform"];
    let online = active_skills(false);
    for skill in cloud_skills {
        assert!(online.contains(skill), "{skill} is inactive online");
    }

    let offline = active_skills(true);
    for skill in cloud_skills {
        assert!(!offline.contains(skill), "{skill} is active offline");
    }
    assert!(offline.contains("pr-comments"));
}

/// Catches a cloud skill that a sync from upstream adds.
#[test]
fn offline_no_active_skill_points_at_the_upstream_host() {
    let skills_dir = resources_dir().join("bundled/skills");
    for skill in active_skills(true) {
        for file in files_under(skills_dir.join(skill)) {
            let content = fs::read(&file).expect("read a skill file");
            assert!(
                !String::from_utf8_lossy(&content).contains(UPSTREAM_HOST),
                "{} mentions {UPSTREAM_HOST}",
                file.display()
            );
        }
    }
}
