//! Google, and the company of an account, which ends a login whose token comes twice.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use serde_json::{Value, json};

use super::{drive, firestore};
use crate::accounts::oauth::pkce::base64url;
use crate::model::testkit::{Answer, Seen};

/// Whether Google serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Serves {
    #[default]
    Well,
    /// Nobody is signed in any more.
    Nobody,
    /// There is no room, or the free amount of the day is used up.
    NoMore,
}

#[derive(Default)]
pub(super) struct World {
    /// What lies in Firestore, by its path.
    pub(super) documents: BTreeMap<String, Value>,
    /// What lies in Drive: a name and what is in it, by the file's id.
    pub(super) drive: BTreeMap<String, (String, Vec<u8>)>,
    pub(super) ids: u32,
    pub(super) sign_ins: u64,
    pub(super) revoked: Vec<String>,
    used: BTreeSet<String>,
    pub(super) twice: bool,
    pub(super) serves: Serves,
}

impl World {
    /// The name and the bytes of every file, in either place.
    pub(super) fn files(&self) -> Vec<(String, Vec<u8>)> {
        let drive = self.drive.values().cloned();
        firestore::files(&self.documents)
            .into_iter()
            .chain(drive)
            .collect()
    }
}

pub(super) fn refusal(status: u16, what: &str, why: &str) -> Answer {
    let said = json!({ "error": { "status": what, "message": why } });
    Answer::status(status, &said.to_string())
}

/// A new token of the company for an old one.
fn token(world: &mut World, seen: &Seen) -> Answer {
    if seen.form("grant_type").as_deref() == Some("authorization_code") {
        let who = base64url(json!({ "email": "me@example.com" }).to_string().as_bytes());
        let scope = "openid email https://www.googleapis.com/auth/drive.appdata";
        world.sign_ins += 1;
        return Answer::ok(
            &json!({ "access_token": "g", "expires_in": 3600, "scope": scope,
            "id_token": format!("x.{who}.x"), "refresh_token": format!("g-{}", world.sign_ins) }),
        );
    }
    let given = seen.form("refresh_token").unwrap();
    if given.starts_with("g-") && world.serves == Serves::Nobody {
        let why = r#"{"error":"invalid_grant","error_description":"Bad Request"}"#;
        return Answer::status(400, why);
    }
    if given.starts_with("g-") {
        return Answer::ok(&json!({ "access_token": "g", "expires_in": 3600 }));
    }
    if !world.used.insert(given) {
        world.twice = true;
        return Answer::status(400, r#"{"error":"invalid_grant"}"#);
    }
    let n = world.used.len();
    Answer::ok(
        &json!({ "access_token": format!("a-{n}"), "refresh_token": format!("r-{n}"),
        "expires_in": 21_600, "token_type": "Bearer" }),
    )
}

fn signs_in(world: &mut World) -> Answer {
    let n = world.sign_ins;
    let says = base64url(json!({ "auth_time": n }).to_string().as_bytes());
    Answer::ok(&json!({ "localId": "u", "email": "me@example.com",
        "idToken": format!("x.{says}.x"), "refreshToken": format!("lasting-{n}") }))
}

/// What the deck at `base` says of itself, and the program that the fleet signs in with at Drive.
fn told(base: &str, is_deck: bool) -> Answer {
    let mut client = json!({ "client_id": "c", "client_secret": "s",
        "auth_uri": format!("{base}/ask"), "token_uri": format!("{base}/token") });
    if is_deck {
        let servers = json!({ "store": base, "accounts": base, "tokens": base });
        let deck = json!({ "project": "p", "apiKey": "k", "client": client, "servers": servers });
        return Answer::ok(&deck);
    }
    client["api"] = json!(base);
    client["revoke_uri"] = json!(format!("{base}/revoke"));
    Answer::ok(&client)
}

/// What Firebase gives for a sign-in that lasts.
fn short_lived(seen: &Seen) -> Answer {
    let lasting = seen.form("refresh_token").unwrap();
    let n = lasting.strip_prefix("lasting-").unwrap();
    Answer::ok(&json!({ "id_token": format!("t-{n}"), "expires_in": "3600" }))
}

pub(super) fn answers(world: &Mutex<World>, seen: &Seen) -> Answer {
    let world = &mut *world.lock().unwrap();
    let base = format!("http://{}", seen.header("host").unwrap());
    match seen.path() {
        "/cdeck.json" => told(&base, true),
        "/program" => told(&base, false),
        "/revoke" => {
            world.revoked.push(seen.form("token").unwrap());
            Answer::ok(&json!({}))
        }
        "/token" if seen.method == "HEAD" => Answer::status(405, ""),
        "/token" => token(world, seen),
        "/v1/accounts:signInWithIdp" => signs_in(world),
        "/v1/token" if world.serves == Serves::Nobody => refusal(400, "", "TOKEN_EXPIRED"),
        "/v1/token" => short_lived(seen),
        _ => stored(world, seen),
    }
}

/// What the stores and the relay answer.
fn stored(world: &mut World, seen: &Seen) -> Answer {
    if world.serves == Serves::Nobody {
        return Answer::status(401, "{}");
    }
    match seen.path() {
        // Nobody has to reach these machines through the relay.
        "/relay" => Answer::status(503, ""),
        at if at.contains("drive/v3/") => drive::answers(world, seen),
        _ => firestore::answers(world, seen),
    }
}
