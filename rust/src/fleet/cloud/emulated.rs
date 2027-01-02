//! The store against Firebase's own emulator, under the rules that the page is deployed with.

use futures_util::future::join_all;
use serde_json::json;

use super::account::{Place, Servers, SignIn, sign_in};
use super::{Cloud, For, Listed, fresh};
use crate::fleet::google::{Done, Fault};

/// Those who get in: each of these has a part of the store to themselves.
const OWNERS: [&str; 3] = [
    "owner@example.com",
    "second@example.com",
    "third@example.com",
];

fn place() -> Place {
    let accounts = "http://127.0.0.1:9199";
    serde_json::from_value(json!({
        "address": "http://127.0.0.1", "project": "demo-cdeck", "apiKey": "any",
        "client": { "client_id": "c", "client_secret": "s" },
        "servers": Servers {
            store: "http://127.0.0.1:8181".to_owned(),
            accounts: format!("{accounts}/identitytoolkit.googleapis.com"),
            tokens: format!("{accounts}/securetoken.googleapis.com"),
        },
    }))
    .unwrap()
}

/// A sign-in of `email`, as Google would vouch for it.
async fn signed_in(email: &str, is_verified: bool) -> SignIn {
    let proof = json!({ "sub": email, "email": email, "email_verified": is_verified });
    sign_in(place(), &proof.to_string()).await.unwrap()
}

/// The store of one fleet, with a token that is good from now on.
async fn store(is: &SignIn, fleet: &str) -> Cloud {
    let cloud = Cloud::new(is.clone(), fleet.to_owned()).unwrap();
    cloud.account.signed.token(None).await.unwrap();
    cloud
}

fn is_out<T>(answer: Done<T>) -> bool {
    answer.is_err_and(|why| matches!(why, Fault::Out(_)))
}

/// Whether `by` has made the file, asked again as long as it is not known.
async fn has_made(by: &Cloud, id: &str, mark: &str) -> bool {
    for _ in 0..20 {
        match by.make(id, "claim", mark.as_bytes()).await {
            Ok(is_mine) if is_mine => return true,
            Ok(_) => return by.read(id).await.unwrap().unwrap() == mark.as_bytes(),
            Err(Fault::Away(_)) => {}
            Err(why) => panic!("{why}"),
        }
    }
    panic!("no answer")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Firebase's emulator, with the rules of the page"]
async fn of_two_machines_exactly_one_makes_a_claim_and_none_takes_it_away() {
    let is = signed_in(OWNERS[0], true).await;
    let fleet = fresh(For::File).unwrap();
    let (a, b) = tokio::join!(store(&is, &fleet), store(&is, &fleet));
    a.begins().await.unwrap();
    for _ in 0..40 {
        let races = (0..25).map(|_| async {
            let id = fresh(For::Claim).unwrap();
            let (one, other) = tokio::join!(has_made(&a, &id, "a"), has_made(&b, &id, "b"));
            assert!(one != other, "{id}: {one} {other}");
            id
        });
        let ids = join_all(races).await;
        assert!(is_out(a.remove(&ids[0]).await));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Firebase's emulator, with the rules of the page"]
async fn a_file_of_any_size_comes_back_as_it_was_and_leaves_nothing_behind() {
    let is = signed_in(OWNERS[1], true).await;
    let fleet = fresh(For::File).unwrap();
    let cloud = store(&is, &fleet).await;
    cloud.begins().await.unwrap();
    let id = fresh(For::File).unwrap();
    let sizes = [5 << 20, 10, 7_000_000, 900_000, 0];
    for (n, size) in sizes.into_iter().enumerate() {
        let all: Vec<u8> = (0..=250).cycle().take(size).collect();
        if n == 0 {
            assert!(cloud.make(&id, "pack", &all).await.unwrap());
        } else {
            cloud.write(&id, all.clone()).await.unwrap();
        }
        let (read, age) = cloud.read_aged(&id).await.unwrap().unwrap();
        assert!(read == all, "{size}");
        assert!((-2_000..60_000).contains(&age), "{age}");
    }
    assert_eq!(cloud.named("pack").await.unwrap(), [&*id]);
    cloud.remove(&id).await.unwrap();
    assert_eq!(cloud.read(&id).await.unwrap(), None);
    cloud.is_called("home").await.unwrap();
    let all = cloud.all().await.unwrap();
    assert!(all.contains(&Listed {
        id: fleet.clone(),
        name: "home".to_owned()
    }));
    cloud.is_gone().await.unwrap();
    assert!(!cloud.all().await.unwrap().iter().any(|one| one.id == fleet));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Firebase's emulator, with the rules of the page"]
async fn nobody_else_gets_in_and_a_later_sign_in_shuts_out_the_earlier_ones() {
    let old = store(&signed_in(OWNERS[2], true).await, "f").await;
    old.begins().await.unwrap();
    let first = old.since().await.unwrap().unwrap();
    for (email, is_verified) in [("other@example.com", true), ("unproven@example.com", false)] {
        let other = store(&signed_in(email, is_verified).await, "f").await;
        assert!(is_out(other.begins().await), "{email}");
        let as_the_owner = SignIn {
            uid: old.account.sign_in().uid.clone(),
            ..other.account.sign_in().clone()
        };
        let other = store(&as_the_owner, "f").await;
        assert!(
            is_out(other.all().await) && is_out(other.named("store").await),
            "{email}"
        );
    }

    // The time of a sign-in is told in seconds.
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    let new = store(&signed_in(OWNERS[2], true).await, "f").await;
    let at = new.account.sign_in().at;
    assert!(at > old.account.sign_in().at);
    assert!(
        is_out(new.shuts_out_the_older(at + 1).await),
        "not past its own"
    );
    assert!(
        is_out(old.shuts_out_the_older(at).await),
        "only the new one may"
    );
    new.shuts_out_the_older(at).await.unwrap();
    assert!(
        is_out(new.shuts_out_the_older(first).await),
        "and it never goes back"
    );
    new.begins().await.unwrap();
    assert!(
        new.make(&fresh(For::File).unwrap(), "store", b"x")
            .await
            .unwrap()
    );
    let id = fresh(For::Claim).unwrap();
    assert!(is_out(old.make(&id, "claim", b"x").await) && is_out(old.named("store").await));
    assert!(is_out(old.begins().await) && is_out(old.since().await));
}
