//! What differs for a strong model: how hard it thinks where nobody says, and how much it is told.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_strong_model_thinks_high_from_the_first_request_to_the_last_unless_somebody_says_otherwise()
 {
    let none = json!({});
    let low = json!({ "effortLevel": "low" });
    let high = Some("high");
    for (settings, set, expected) in [
        (&none, vec![], high),
        (&none, vec![("tier", json!("T1"))], high),
        (&none, vec![("tier", json!("T3"))], None),
        (&none, vec![("effort", json!("medium"))], Some("medium")),
        (&low, vec![], Some("low")),
    ] {
        let script = vec![write("a.txt", "one\n"), Says::Words("Done.")];
        let mut rig = Rig::with(&[("claude/settings.json", settings)], script);
        rig.set(&set);
        rig.say("change it").await;
        let requests = rig.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            let request: Value = serde_json::from_str(request).unwrap();
            let effort = request["output_config"]["effort"].as_str();
            assert_eq!(effort, expected, "{settings} {set:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_strong_model_is_not_told_how_to_go_about_it() {
    let item =
        json!({ "add": { "text": "change it", "kind": "development" }, "start": "change it" });
    for (tier, is_told) in [("T2", false), ("T3", true)] {
        let script = vec![Says::Call("list", item.clone()), write("a.txt", "one\n")];
        let mut rig = Rig::new(script);
        rig.set(&[("tier", json!(tier))]);
        rig.say("change it").await;
        let last = rig.requests().pop().unwrap();
        for words in ["In hand: i1", "# How to go about it", "`add` every point"] {
            assert_eq!(last.contains(words), is_told, "{tier}: {words}");
        }
        assert!(last.contains("# How to work"));
    }
}
