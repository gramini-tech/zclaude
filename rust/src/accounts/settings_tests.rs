//! The managed settings copy: the fast check, fold-back, the compare-and-swap, and
//! the provider filter.

use std::path::Path;

use crate::accounts::settings_sync::{
    Applied, Paths, apply_settings, plan_settings, settings_current, sync_settings,
    without_injected_settings,
};
use crate::accounts::test_support::{Scratch, put};

const DEFAULT: &str = "{\n  \"env\": {\n    \"ANTHROPIC_API_KEY\": \"sk-x\",\n    \"ANTHROPIC_MODEL\": \"claude-z\",\n    \"CDECK_SAY\": \"hi\"\n  },\n  \"model\": \"claude-z\",\n  \"permissions\": {\n    \"allow\": [\n      \"Bash(ls)\"\n    ]\n  }\n}\n";

fn setup() -> (Scratch, Paths, std::path::PathBuf) {
    let scratch = Scratch::new();
    put(&scratch.path("home/.claude/settings.json"), DEFAULT);
    let config = scratch.path("cdeck/profiles/a/home");
    let root = scratch.path("cdeck/profiles/a");
    std::fs::create_dir_all(&config).unwrap();
    let paths = Paths::new(
        &scratch.default_dir(),
        &root.to_string_lossy(),
        &config.to_string_lossy(),
    );
    let lock = scratch.home.credentials_lock();
    (scratch, paths, lock)
}

#[test]
fn the_fast_check_needs_no_parse_and_turns_false_when_either_file_moves() {
    let (_scratch, paths, lock) = setup();
    assert!(!settings_current(&paths), "nothing was ever synced");
    let first = sync_settings(&paths, false, &lock).unwrap();
    assert!(first.pushed && first.folded.is_empty());
    assert!(settings_current(&paths));
    // A change inside the profile (a /permissions change there).
    let home = std::fs::read_to_string(&paths.home)
        .unwrap()
        .replace("\"Bash(ls)\"", "\"Bash(ls)\",\n      \"Read\"");
    std::fs::write(&paths.home, home).unwrap();
    assert!(!settings_current(&paths));
    let second = sync_settings(&paths, false, &lock).unwrap();
    assert_eq!(second.folded, ["permissions.allow"]);
    let global = std::fs::read_to_string(&paths.global).unwrap();
    assert!(
        global.contains("\"Read\""),
        "the change was folded back into the main settings"
    );
    assert!(settings_current(&paths));
    // The same bytes rewritten (Claude Code's temp file and rename) is a miss on
    // the fast check and a no-op plan.
    let same = std::fs::read(&paths.global).unwrap();
    std::fs::write(paths.global.with_extension("tmp"), same).unwrap();
    std::fs::rename(paths.global.with_extension("tmp"), &paths.global).unwrap();
    assert!(!settings_current(&paths));
    let third = sync_settings(&paths, false, &lock).unwrap();
    assert!(!third.pushed && third.folded.is_empty());
    assert!(settings_current(&paths));
}

#[test]
fn a_plan_made_against_older_files_is_refused_as_stale() {
    let (_scratch, paths, lock) = setup();
    let plan = plan_settings(&paths, false).unwrap();
    // Another session wrote the main settings in between.
    std::fs::write(&paths.global, "{\n  \"theme\": \"dark\"\n}\n").unwrap();
    assert_eq!(apply_settings(&plan, &lock).unwrap(), Applied::Stale);
    assert!(
        !paths.home.exists(),
        "nothing was written from the stale plan"
    );
    // Planning again against the new file, the copy carries the new content.
    sync_settings(&paths, false, &lock).unwrap();
    assert!(
        std::fs::read_to_string(&paths.home)
            .unwrap()
            .contains("dark")
    );
}

#[test]
fn a_change_claude_code_writes_in_the_profile_during_a_sync_is_not_overwritten() {
    let (_scratch, paths, lock) = setup();
    sync_settings(&paths, false, &lock).unwrap();
    // A first change inside the profile; a plan is made for it.
    let first = std::fs::read_to_string(&paths.home)
        .unwrap()
        .replace("\"Bash(ls)\"", "\"Bash(ls)\",\n      \"Read\"");
    std::fs::write(&paths.home, &first).unwrap();
    let plan = plan_settings(&paths, false).unwrap();
    // Before it is applied, the session writes a second change in the profile.
    let second = first.replace("\"model\": \"claude-z\"", "\"model\": \"claude-y\"");
    std::fs::write(&paths.home, &second).unwrap();
    assert_eq!(
        apply_settings(&plan, &lock).unwrap(),
        Applied::Stale,
        "the plan was made against an older copy"
    );
    assert_eq!(std::fs::read_to_string(&paths.home).unwrap(), second);
    // Planned again, both changes reach the main settings.
    sync_settings(&paths, false, &lock).unwrap();
    let global = std::fs::read_to_string(&paths.global).unwrap();
    assert!(
        global.contains("\"Read\"") && global.contains("claude-y"),
        "{global}"
    );
}

#[test]
fn neither_the_auth_keys_nor_the_zai_model_keys_cross_into_a_profile() {
    let (_scratch, paths, lock) = setup();
    sync_settings(&paths, true, &lock).unwrap();
    let zai = std::fs::read_to_string(&paths.home).unwrap();
    assert!(zai.contains("CDECK_SAY") && zai.contains("permissions"));
    assert!(
        !zai.contains("ANTHROPIC_API_KEY")
            && !zai.contains("ANTHROPIC_MODEL")
            && !zai.contains("\"model\"")
    );
    let base = std::fs::read_to_string(&paths.base).unwrap();
    assert_eq!(base, zai, "the base is what was pushed");
}

#[test]
fn a_change_made_inside_a_profile_to_a_private_path_is_not_folded_back() {
    let (scratch, paths, lock) = setup();
    sync_settings(&paths, false, &lock).unwrap();
    let home = std::fs::read_to_string(&paths.home).unwrap().replace(
        "\"CDECK_SAY\": \"hi\"",
        "\"CDECK_SAY\": \"hi\",\n    \"ANTHROPIC_BASE_URL\": \"http://elsewhere\"",
    );
    std::fs::write(&paths.home, home).unwrap();
    let done = sync_settings(&paths, false, &lock).unwrap();
    assert!(
        done.folded.is_empty(),
        "a private path stays in the profile: {:?}",
        done.folded
    );
    assert!(
        !std::fs::read_to_string(&paths.global)
            .unwrap()
            .contains("elsewhere")
    );
    let _ = scratch;
    assert!(Path::new(&paths.home).read_link().is_err());
}

#[test]
fn an_unparseable_main_settings_file_leaves_the_copy_alone_and_says_so() {
    let (_scratch, paths, lock) = setup();
    sync_settings(&paths, false, &lock).unwrap();
    let before = std::fs::read_to_string(&paths.home).unwrap();
    std::fs::write(&paths.global, "{ half written").unwrap();
    let done = sync_settings(&paths, false, &lock).unwrap();
    assert!(
        done.error
            .as_deref()
            .is_some_and(|e| e.contains("not valid JSON"))
    );
    assert_eq!(std::fs::read_to_string(&paths.home).unwrap(), before);
    assert!(!settings_current(&paths), "so the next launch looks again");
}

/// Another session's settings file is taken off however it was given; the person's own file, and
/// anything after `--`, stay.
#[test]
fn a_launch_drops_the_settings_file_of_an_earlier_session() {
    let args = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let old = "/h/.cdeck/profiles/gramini/session-settings-6667f17292bb.json";
    for (given, left) in [
        (format!("--settings {old} --resume 4e84"), "--resume 4e84"),
        (format!("--resume 4e84 --settings={old}"), "--resume 4e84"),
        (
            "--settings mine.json -c".to_owned(),
            "--settings mine.json -c",
        ),
        ("--settings".to_owned(), "--settings"),
        (
            format!("-p -- --settings {old}"),
            &format!("-p -- --settings {old}"),
        ),
    ] {
        assert_eq!(
            without_injected_settings(&args(&given)),
            args(left),
            "{given}"
        );
    }
}
