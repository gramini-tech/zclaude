//! Plan mode and the plan skill are one.

use super::*;

fn told(rig: &Rig, what: &str) -> usize {
    let bodies = rig.bodies().into_iter();
    let has = |body: &Body| matches!(body, Body::Told { text, .. } if text.contains(what));
    bodies.filter(has).count()
}

const LEADS: &str = "a plan is made by this skill alone";
const OPEN: &str = "The plan is at \"Phase 0\"";

#[tokio::test(flavor = "multi_thread")]
async fn plan_mode_is_led_by_the_plan_skill_and_goes_through_its_phases() {
    let mut rig = Rig::new(vec![
        Says::Words("Here is a plan."),
        Says::Words("I cannot go on."),
        Says::Words("Still not."),
        Says::Words("Still not."),
        Says::Words("Hello."),
        Says::Words("Again."),
        Says::Words("Again."),
    ]);
    rig.set(&[("mode", json!("plan"))]);
    rig.say("plan the export").await;
    // It is sent back to the open phase once, and may end its turn then.
    assert_eq!((told(&rig, LEADS), told(&rig, OPEN)), (1, 1));
    assert_eq!((rig.end(), rig.requests().len()), (TurnEnd::Done, 2));
    rig.say("the second thing").await;
    assert_eq!(told(&rig, LEADS), 1, "it is under way");

    rig.set(&[("mode", json!("edits"))]);
    rig.say("hello").await;
    let before = told(&rig, OPEN);
    assert_eq!((told(&rig, LEADS), before), (1, 2));
    rig.set(&[("mode", json!("plan"))]);
    rig.say("another plan").await;
    assert_eq!((told(&rig, LEADS), told(&rig, OPEN)), (2, 3));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_skill_used_by_its_name_is_not_begun_twice() {
    let mut rig = Rig::new(vec![Says::Words("a"), Says::Words("b")]);
    rig.set(&[("mode", json!("plan"))]);
    rig.say("/plan the export").await;
    assert_eq!((told(&rig, LEADS), told(&rig, "# Plan a feature")), (0, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_is_told_to_commit_a_plan_that_is_still_made() {
    for (mode, is_told) in [("plan", 0), ("edits", 1)] {
        let write =
            json!({ "changes": [{ "path": "plans/0001-dates.md", "create": "# Dates\n" }] });
        let mut says = vec![Says::Call("edit", write)];
        says.extend((0..4).map(|_| Says::Words("Written.")));
        let mut rig = Rig::new(says);
        let mut git = std::process::Command::new("git");
        let git = git.arg("-C").arg(&rig.work).args(["init", "-q"]);
        assert!(git.status().unwrap().success());
        rig.set(&[("mode", json!(mode))]);
        rig.say("plan the export").await;
        assert!(rig.work.join("plans/0001-dates.md").exists(), "{mode}");
        assert_eq!(
            told(&rig, "A plan belongs to the repository"),
            is_told,
            "{mode}"
        );
    }
}
