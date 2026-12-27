use super::table::*;
use super::*;

#[test]
fn a_command_is_a_name_after_a_slash_and_a_path_is_none() {
    assert_eq!(split(" /help "), Some(("help", "")));
    assert_eq!(
        split("/goal  a page\nloads "),
        Some(("goal", "a page\nloads"))
    );
    assert_eq!(split("/usr/bin is full"), None);
    assert_eq!(split("/ help"), None);
    assert_eq!(split("say /help"), None);
}

#[test]
fn every_name_calls_up_one_thing() {
    let mut names: Vec<&str> = ROWS.iter().map(|row| row.name).collect();
    names.extend(ROWS.iter().flat_map(|row| row.aliases));
    names.extend(ELSEWHERE.iter().map(|(name, _)| *name));
    let once: BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(once.len(), names.len(), "{names:?}");
}

#[test]
fn a_skill_takes_the_place_of_a_command_with_its_name() {
    let skills = BTreeSet::from(["diff".to_owned()]);
    let names: Vec<&str> = listed(&skills).map(|[name, ..]| name).collect();
    assert!(!names.contains(&"diff") && names.contains(&"goal"));
}
