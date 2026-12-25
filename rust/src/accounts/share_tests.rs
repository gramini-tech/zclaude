//! The shared links: the fast check, the plan, privacy on and off.

use std::path::Path;

use crate::accounts::share::{Applied, LinkPlan, apply_links, links_current, plan_links};
#[cfg(unix)]
use crate::accounts::share::{ChangeApplied, LinkAction, Start, apply_change, plan_change};
use crate::accounts::test_support::{Scratch, put, rich_default};

fn config_dir(scratch: &Scratch, name: &str) -> String {
    let path = scratch.path(&format!("cdeck/profiles/{name}/home"));
    std::fs::create_dir_all(&path).unwrap();
    path.to_string_lossy().into_owned()
}

fn profile_root(scratch: &Scratch, name: &str) -> String {
    scratch
        .path(&format!("cdeck/profiles/{name}"))
        .to_string_lossy()
        .into_owned()
}

fn link(scratch: &Scratch, config: &str, share: (bool, bool)) -> Applied {
    let default = scratch.default_dir();
    apply_links(&plan_links(&default, config, share).unwrap(), 1_000).unwrap()
}

#[test]
fn nothing_is_current_until_every_shared_item_is_a_link() {
    let scratch = Scratch::new();
    rich_default(&scratch);
    let config = config_dir(&scratch, "a");
    let all = (true, true);
    assert!(
        !links_current(&scratch.default_dir(), &config, all),
        "nothing is linked yet"
    );
    let done = link(&scratch, &config, all);
    assert_eq!(
        done.linked.len(),
        18,
        "nine directories, one file, seven history directories, one history file"
    );
    assert!(done.adopted.is_empty() && done.kept.is_empty() && done.occupied.is_empty());
    assert!(links_current(&scratch.default_dir(), &config, all));
    // An atomic write replaced one link by a real file: no longer current, and
    // a file where a link belongs is left alone, as Node does.
    std::fs::remove_file(Path::new(&config).join("CLAUDE.md")).unwrap();
    put(&Path::new(&config).join("CLAUDE.md"), "mine\n");
    assert!(!links_current(&scratch.default_dir(), &config, all));
    let repaired = link(&scratch, &config, all);
    assert_eq!(repaired.occupied, ["CLAUDE.md"]);
    assert!(!links_current(&scratch.default_dir(), &config, all));
    std::fs::remove_file(Path::new(&config).join("CLAUDE.md")).unwrap();
    link(&scratch, &config, all);
    assert!(links_current(&scratch.default_dir(), &config, all));
}

#[cfg(unix)]
#[test]
fn a_link_to_somewhere_else_is_relinked_and_an_odd_entry_is_left_alone() {
    let scratch = Scratch::new();
    rich_default(&scratch);
    let config = config_dir(&scratch, "a");
    let elsewhere = scratch.path("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, Path::new(&config).join("skills")).unwrap();
    put(
        &Path::new(&config).join("rules"),
        "a file where a shared directory belongs\n",
    );
    let default = scratch.default_dir();
    let plan = plan_links(&default, &config, (true, true)).unwrap();
    let items: Vec<_> = plan
        .actions
        .iter()
        .filter(|a| matches!(a, LinkAction::Relink { .. } | LinkAction::Occupied { .. }))
        .collect();
    assert!(
        matches!(
            items.as_slice(),
            [
                LinkAction::Relink { item: "skills" },
                LinkAction::Occupied { item: "rules" }
            ]
        ),
        "{items:?}"
    );
    let done = apply_links(&plan, 1).unwrap();
    assert_eq!(done.occupied, ["rules"]);
    assert!(
        Path::new(&config).join("rules").is_file(),
        "occupied items are not touched"
    );
}

#[cfg(unix)]
#[test]
fn privacy_on_copies_the_settings_and_starts_history_empty() {
    let scratch = Scratch::new();
    rich_default(&scratch);
    let config = config_dir(&scratch, "a");
    link(&scratch, &config, (true, true));
    let default = scratch.default_dir();
    let root = profile_root(&scratch, "a");
    let plan = plan_change(&default, &config, &root, (true, true), (false, false), 5).unwrap();
    assert_eq!(plan.privatise.len(), 18);
    assert!(plan.privatise.iter().all(|(item, _)| {
        let settings = crate::accounts::share::SHARED_DIRS.contains(item)
            || crate::accounts::share::SHARED_FILES.contains(item);
        settings
            == matches!(
                plan.privatise.iter().find(|(i, _)| i == item).unwrap().1,
                Start::Copy
            )
    }));
    let done: ChangeApplied = apply_change(&plan, 5).unwrap();
    assert_eq!(done.made_private.len(), 18);
    let home = Path::new(&config);
    assert!(
        !std::fs::symlink_metadata(home.join("skills"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        home.join("skills/keep").exists(),
        "settings items are a copy of the global ones"
    );
    assert!(!home.join("projects/keep").exists(), "history starts empty");
    assert!(home.join("projects").is_dir());
    assert_eq!(
        std::fs::read_to_string(home.join("CLAUDE.md")).unwrap(),
        "one line\n"
    );
    assert_eq!(
        std::fs::read_to_string(home.join("history.jsonl")).unwrap(),
        "",
        "history file starts empty"
    );
    assert!(
        links_current(&default, &config, (false, false)),
        "nothing shared, nothing to link"
    );
}

#[cfg(unix)]
#[test]
fn privacy_off_archives_the_private_items_and_relinks_without_merging() {
    let scratch = Scratch::new();
    rich_default(&scratch);
    let config = config_dir(&scratch, "a");
    link(&scratch, &config, (true, true));
    let default = scratch.default_dir();
    let root = profile_root(&scratch, "a");
    let off = plan_change(&default, &config, &root, (true, true), (false, false), 5).unwrap();
    apply_change(&off, 5).unwrap();
    put(
        &Path::new(&config).join("skills/private/SKILL.md"),
        "# private\n",
    );
    std::fs::remove_file(Path::new(&config).join("CLAUDE.md")).unwrap();
    put(&Path::new(&config).join("CLAUDE.md"), "private rules\n");

    let on = plan_change(
        &default,
        &config,
        &root,
        (false, false),
        (true, true),
        1_797_757_200_000,
    )
    .unwrap();
    let done = apply_change(&on, 1_797_757_200_000).unwrap();
    let (archive, items) = done.archived.as_ref().unwrap();
    assert_eq!(items.len(), 18, "every private item is kept");
    assert!(
        archive.ends_with("private-archive/20261220T090000Z"),
        "{archive}"
    );
    let archived = Path::new(archive);
    assert_eq!(
        std::fs::read_to_string(archived.join("CLAUDE.md")).unwrap(),
        "private rules\n"
    );
    assert!(archived.join("skills/private/SKILL.md").exists());
    // Nothing private reached the shared copy.
    assert!(!Path::new(&default).join("skills/private").exists());
    assert_eq!(
        std::fs::read_to_string(Path::new(&default).join("CLAUDE.md")).unwrap(),
        "one line\n"
    );
    assert!(links_current(&default, &config, (true, true)));
}

#[test]
fn a_plan_is_only_a_description_until_it_is_applied() {
    let scratch = Scratch::new();
    rich_default(&scratch);
    let config = config_dir(&scratch, "a");
    let plan: LinkPlan = plan_links(&scratch.default_dir(), &config, (true, false)).unwrap();
    assert_eq!(plan.actions.len(), 10);
    assert_eq!(plan.current.len(), 0);
    assert!(
        !Path::new(&config).join("skills").exists(),
        "planning wrote nothing"
    );
    apply_links(&plan, 0).unwrap();
    assert!(Path::new(&config).join("skills").exists());
}
