//! Years of talk are listed in a moment.

use std::time::Instant;

use super::super::chat::Chat;
use super::super::looks::Stretch;
use super::super::post::{Post, What};
use super::super::scribe::message;
use super::{NOW, written};
use crate::agui::event::Role;
use crate::session::block::Block;

#[test]
#[ignore = "speed: run with --release -- --ignored"]
fn a_hundred_thousand_posts_are_listed_in_under_100_ms() {
    let dir = tempfile::tempdir().unwrap();
    let open = || Chat::open(dir.path().join("inbox"), "den", "home").unwrap();
    let chat = open();
    let text = "The build is green on both machines. ".repeat(12);
    for room in 0..100 {
        let post = |n: usize| {
            let id = format!("p{room}.{n}");
            let message = message(&id.as_str().into(), Role::User, &[Block::text(&text)]);
            let what = What::Message { message };
            Post {
                room: format!("s{room}").as_str().into(),
                ..written(&id, what)
            }
        };
        assert_eq!(chat.post((0..1000).map(post).collect()).unwrap(), 1000);
    }
    drop(chat);
    let begun = Instant::now();
    let chat = open();
    let opening = begun.elapsed();
    let begun = Instant::now();
    let heads = chat.heads(NOW);
    let listing = begun.elapsed();
    let begun = Instant::now();
    let shown = chat
        .shown(&"s7".into(), &Stretch::default(), NOW)
        .unwrap()
        .0
        .len();
    let showing = begun.elapsed();
    crate::model::cli::out(&format!(
        "opened in {opening:?}, listed in {listing:?}, {shown} posts shown in {showing:?}, {} bytes",
        chat.bytes()
    ));
    assert_eq!((heads.len(), shown), (100, 1000));
    assert!(
        (listing + showing).as_millis() < 100,
        "{listing:?} and {showing:?}"
    );
}
