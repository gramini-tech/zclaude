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

#[test]
fn a_project_goes_where_it_is_already_else_to_the_same_place_from_its_remote() {
    let project = |path: &str, home: Option<&str>, within: &str, url: Option<&str>| Project {
        path: path.into(),
        home: home.map(Into::into),
        within: within.into(),
        from: url.map(|url| Origin {
            url: url.into(),
            branch: Some("main".into()),
        }),
    };
    let web = project(
        "/Users/a/work/shop/web",
        Some("~/work/shop/web"),
        "web",
        Some("git@example.com:a/shop.git"),
    );
    let same = project("/srv/shop", None, "", Some("https://example.com/a/shop"));
    assert_eq!(place_of(&web, &[same]), ("/srv/shop/web".into(), None));
    let (path, from) = place_of(&web, &[]);
    assert_eq!((path.as_str(), from), ("~/work/shop/web", web.from.clone()));
    let plain = project("/Users/a/notes", Some("~/notes"), "", None);
    assert_eq!(place_of(&plain, &[web]), ("~/notes".into(), None));
}
