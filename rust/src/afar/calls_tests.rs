//! A browser's end against the real one, over a wire that is a queue.

use http_body_util::Full;
use hyper::body::Frame as Part;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;

use super::super::noise::tests::both;
use super::super::testkit::{Browser, ask};
use super::*;
use crate::model::dice::Dice;
use crate::wire::over;

/// What the service does at each path: says back what it hears as it comes, gives so many bytes, never
/// ends, or ends with words after the body.
async fn does(request: Request<Incoming>) -> Result<Response<Body>, std::io::Error> {
    let path = request.uri().path().to_owned();
    if path == "/echo" {
        let body = request.into_body().map_err(std::io::Error::other);
        return Ok(Response::new(body.boxed_unsync()));
    }
    if path == "/rpc" {
        let mut after = HeaderMap::new();
        after.insert("grpc-status", HeaderValue::from_static("0"));
        let parts = [
            Ok(Part::data(Bytes::from_static(b"word"))),
            Ok(Part::trailers(after)),
        ];
        return Ok(Response::new(
            StreamBody::new(stream::iter(parts)).boxed_unsync(),
        ));
    }
    if path == "/never" {
        return Ok(Response::new(
            StreamBody::new(stream::pending()).boxed_unsync(),
        ));
    }
    let size = path.trim_start_matches("/give/").parse().unwrap();
    let all = Full::new(Bytes::from(vec![7; size])).map_err(|never| match never {});
    let mut answer = Response::new(all.boxed_unsync());
    answer
        .headers_mut()
        .insert("content-type", HeaderValue::from_static("text/plain"));
    Ok(answer)
}

async fn stands() -> Browser {
    let (near, far) = tokio::io::duplex(64 << 10);
    let (mine, theirs) = both();
    let serves = over::server().serve_connection(TokioIo::new(far), service_fn(does));
    tokio::spawn(serves);
    let (asks, connection) = over::client().handshake(TokioIo::new(near)).await.unwrap();
    tokio::spawn(connection);
    let (says, comes) = mpsc::channel(64);
    let (said, hears) = mpsc::channel(64);
    let sends = move |sealed| {
        let said = said.clone();
        async move { said.send(sealed).await.is_ok() }
    };
    tokio::spawn(answer(theirs, comes, sends, asks));
    Browser::on(mine, says, hears)
}

#[tokio::test]
async fn a_call_speaks_both_ways_and_what_is_said_after_a_body_comes_along() {
    let mut page = stands().await;
    page.say(1, ask("/echo", true)).await;
    page.say(1, What::Body(Bytes::from_static(b"one"))).await;
    // The first word is back before the last one was said.
    let mut heard = Vec::new();
    while heard.is_empty() {
        if let What::Body(piece) = page.hear().await.what {
            heard.extend_from_slice(&piece);
        }
    }
    assert_eq!(heard, b"one");
    page.say(1, What::Body(Bytes::from_static(b"two"))).await;
    page.say(1, What::End(Heads::new())).await;
    page.say(2, ask("/rpc", false)).await;
    let all = page.all_of(&[1, 2]).await;
    assert_eq!(all[&1].bytes, b"two");
    let after = vec![("grpc-status".to_owned(), "0".to_owned())];
    assert_eq!(
        (all[&2].bytes.as_slice(), &all[&2].after),
        (&b"word"[..], &Some(after))
    );
}

#[tokio::test]
async fn a_large_answer_waits_until_it_is_used_and_holds_up_no_small_one() {
    let mut page = stands().await;
    page.say(1, ask("/give/20000000", false)).await;
    let mut came = 0;
    while came < WINDOW {
        if let What::Body(piece) = page.hear().await.what {
            came += piece.len();
        }
    }
    assert_eq!(came, WINDOW);
    page.say(2, ask("/give/3", false)).await;
    // Nothing more of the first comes, for none of it was used.
    let small = page.all_of(&[2]).await;
    assert_eq!(small[&2].bytes, [7; 3]);
    assert!(!page.has_heard_of_others());
    page.say(1, What::More(u32::try_from(WINDOW).unwrap()))
        .await;
    let rest = page.all_of(&[1]).await;
    assert_eq!(rest[&1].bytes.len() + WINDOW, 20_000_000);
}

#[tokio::test]
async fn calls_in_any_order_with_any_cut_lose_and_double_nothing() {
    let mut dice = Dice(11);
    for _ in 0..40 {
        let mut page = stands().await;
        let sizes: Vec<usize> = (0..8).map(|_| dice.one_of(90_000)).collect();
        for (at, size) in (1..).zip(&sizes) {
            page.say(at, ask(&format!("/give/{size}"), false)).await;
        }
        let cut = u32::try_from(1 + dice.one_of(8)).unwrap();
        page.say(cut, What::Cancel).await;
        let kept: Vec<u32> = (1..=8).filter(|at| *at != cut).collect();
        let all = page.all_of(&kept).await;
        for at in kept {
            assert_eq!(
                all[&at].bytes.len(),
                sizes[at as usize - 1],
                "{at} beside {cut}"
            );
        }
    }
}

#[tokio::test]
async fn an_end_that_keeps_to_no_rule_is_hung_up_on() {
    let say_all = |all: Vec<(u32, What)>| async {
        let mut page = stands().await;
        for (stream, what) in all {
            page.say(stream, what).await;
        }
        page.is_over().await
    };
    let more = What::More(1);
    assert!(
        say_all(vec![(1, more.clone())]).await,
        "a call that never was"
    );
    assert!(
        say_all(vec![(1, ask("/never", false)), (1, more)]).await,
        "more room than there is"
    );
    assert!(
        say_all(vec![(2, ask("/never", false)), (1, ask("/never", false))]).await,
        "an old number"
    );
    let too_much = (0..9).map(|_| (1, What::Body(Bytes::from(vec![0; PIECE]))));
    let begun = [(1, ask("/never", true))];
    assert!(
        say_all(begun.into_iter().chain(too_much).collect()).await,
        "more than may be on its way"
    );

    let page = stands().await;
    page.says
        .send(Bytes::from_static(b"not sealed"))
        .await
        .unwrap();
    assert!(page.is_over().await);
    let mut page = stands().await;
    page.say(1, ask("no path", false)).await;
    assert!(
        page.all_of(&[1]).await[&1].was_cancelled,
        "the line itself goes on"
    );
}
