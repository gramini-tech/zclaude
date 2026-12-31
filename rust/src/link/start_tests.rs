use super::*;

#[test]
fn the_machine_with_the_most_room_is_proposed_and_one_that_cannot_tell_comes_last() {
    let row = |id: &str, up: bool, room: Value, api: u32| json!({"id": id, "up": up, "is": {"api": api, "room": room}});
    let best = |all: &[Value]| with_most_room(all).map(|row| row["id"].clone());
    let me = row("me", true, json!(2), API);
    let all = [
        me.clone(),
        row("lab", true, json!(5), API),
        row("off", false, json!(9), API),
        row("old", true, json!(9), API - 1),
        row("dumb", true, Value::Null, API),
    ];
    assert_eq!(best(&all), Some(json!("lab")));
    assert_eq!(
        best(&[me, row("lab", true, json!(2), API)]),
        Some(json!("me")),
        "none is better than the one you are at"
    );
    let dumb = row("dumb", true, Value::Null, API);
    assert_eq!(
        best(&[dumb, row("full", true, json!(0), API)]),
        Some(json!("full"))
    );
    assert_eq!(best(&[]), None);
}

#[test]
fn any_is_the_machine_with_the_most_room_unless_the_project_is_only_here() {
    let all = |most: Value| json!({"machines": [{"id": "me"}, {"id": "lab"}], "most_room": most});
    assert_eq!(elsewhere(&all(json!("lab")), false), Some("lab".into()));
    for (most, is_bound) in [("lab", true), ("me", false)] {
        assert_eq!(elsewhere(&all(json!(most)), is_bound), None, "{most}");
    }
    assert_eq!(elsewhere(&all(Value::Null), false), None);
}
