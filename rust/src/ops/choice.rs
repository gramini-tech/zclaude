//! `use` and `pin`: which account every claude on the machine starts on, and
//! the folders that keep one of their own (Node's account-commands.js,
//! `zclaude api state|use|pin|unpin`).

use std::path::PathBuf;

use crate::model::active::{self, AUTO_ACCOUNT, Accounts, DEFAULT_ACCOUNT};
use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::paths::{Home, folds_case};
use crate::model::registry::{CLASS_ORDER, Registry};
use crate::providers::ProviderId;
use serde_json::{Value, json};

use crate::model::collate::locale_compare;
use crate::ops::shims;

/// The folder the daemon was started in: only a base for a relative path, which clients never send.
pub(crate) fn base_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
}

/// `accounts.json` with the shims' state, as `zclaude api state` prints it.
fn overview(ctx: &Ctx<'_>) -> Value {
    let accounts = Accounts::read(ctx.home, &base_dir());
    let mut body = accounts.to_value();
    if let Some(fields) = body.as_object_mut() {
        fields.insert("shims".into(), shims::status(ctx));
    }
    body
}

/// The classes a server of this equivalence answers, as a phrase: "haiku-class", "sonnet- and haiku-class".
fn answered_phrase(equivalent: &str) -> String {
    let upto = CLASS_ORDER
        .iter()
        .position(|c| *c == equivalent)
        .unwrap_or(1);
    let answered: Vec<&str> = CLASS_ORDER.iter().take(upto + 1).rev().copied().collect();
    match answered.as_slice() {
        [one] => format!("{one}-class"),
        [init @ .., last] => {
            let head: Vec<String> = init.iter().map(|c| format!("{c}-")).collect();
            format!("{} and {last}-class", head.join(", "))
        }
        [] => String::new(),
    }
}

/// The account a name means, or a usage error listing the ones that exist.
fn require_account(home: &Home, name: &str, what: &str) -> Result<String, ApiError> {
    let (registry, _) = Registry::read(&home.registry(), &base_dir());
    let mut ids: Vec<&str> = vec![AUTO_ACCOUNT, DEFAULT_ACCOUNT];
    let mut registered: Vec<&str> = registry.profiles.iter().map(|p| p.name.as_str()).collect();
    registered.sort_by(|a, b| locale_compare(a, b));
    ids.extend(registered);
    let found = ids.iter().copied().find(|id| *id == name).or_else(|| {
        folds_case()
            .then(|| {
                ids.iter()
                    .copied()
                    .find(|id| id.to_lowercase() == name.to_lowercase())
            })
            .flatten()
    });
    let Some(found) = found else {
        let usable: Vec<&str> = ids
            .iter()
            .copied()
            // The built-ins (auto, claude) are in no registry: they stay in the list.
            .filter(|id| {
                registry
                    .get(id)
                    .is_none_or(|p| p.provider != ProviderId::Local)
            })
            .collect();
        return Err(
            ApiError::invalid(format!("There is no account called \"{name}\"."))
                .with_hint(format!("One of: {}.", usable.join(", "))),
        );
    };
    if let Some(equivalent) = registry
        .get(found)
        .and_then(|p| p.server.as_ref())
        .map(|server| &server.equivalent)
    {
        let class = if CLASS_ORDER.contains(&equivalent.as_str()) {
            equivalent.as_str()
        } else {
            "sonnet"
        };
        return Err(
            ApiError::invalid(format!("\"{found}\" is a local model server, so it cannot {what}.")).with_hint(
                format!(
                    "It answers {} work for your sessions through the router (`zclaude router on`); the main agent stays on Claude.",
                    answered_phrase(class)
                ),
            ),
        );
    }
    Ok(found.to_owned())
}

fn io_error(error: &std::io::Error) -> ApiError {
    ApiError::internal(format!("could not write accounts.json: {error}"))
}

/// `GET use`.
pub(crate) fn state(ctx: &Ctx<'_>) -> Value {
    overview(ctx)
}

/// `POST use {name}`: make `name` the account new sessions start on.
pub(crate) fn set_active(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let name = call.field("name").unwrap_or_default();
    if name.is_empty() {
        return Err(ApiError::invalid("An account is needed."));
    }
    let account = require_account(ctx.home, name, "be the account sessions start on")?;
    active::set_active(
        ctx.home,
        &account,
        &crate::model::time::iso_js(crate::model::time::now_js()),
        &base_dir(),
    )
    .map_err(|e| io_error(&e))?;
    tracing::info!(account = %account, "active account set");
    (ctx.emit)(json!({ "kind": "use", "account": account }));
    Ok(overview(ctx))
}

/// The folder a pin call names: absolute, so the daemon's own folder never decides.
fn pin_dir(call: &Call) -> Result<String, ApiError> {
    let dir = call
        .field("dir")
        .or_else(|| call.query("dir"))
        .filter(|d| !d.is_empty())
        .ok_or_else(|| ApiError::invalid("A folder is needed to pin."))?;
    if dir.starts_with('/') || dir.chars().nth(1) == Some(':') {
        Ok(dir.to_owned())
    } else {
        Err(ApiError::invalid(
            "A folder to pin must be an absolute path.",
        ))
    }
}

fn pin_body(done: &active::PinDone) -> Value {
    json!({
        "dir": done.dir,
        "account": done.account,
        "pins": active::pins_value(&done.pins),
    })
}

/// `POST pin {name, dir}`.
pub(crate) fn pin(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let dir = pin_dir(call)?;
    let name = call.field("name").unwrap_or_default();
    if name.is_empty() {
        return Err(ApiError::invalid("An account is needed."));
    }
    let account = require_account(ctx.home, name, "be a folder's account")?;
    let done =
        active::set_pin(ctx.home, &dir, Some(&account), &base_dir()).map_err(|e| io_error(&e))?;
    tracing::info!(dir = %done.dir, account = %account, "folder pinned");
    (ctx.emit)(json!({ "kind": "pin", "dir": done.dir }));
    Ok(pin_body(&done))
}

/// `DELETE pin?dir=`.
pub(crate) fn unpin(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let dir = pin_dir(call)?;
    let done = active::set_pin(ctx.home, &dir, None, &base_dir()).map_err(|e| io_error(&e))?;
    (ctx.emit)(json!({ "kind": "pin", "dir": done.dir }));
    Ok(pin_body(&done))
}

#[cfg(test)]
mod tests {
    use crate::model::env::Env;

    use super::*;

    const NODE_ACCOUNTS: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/ops/accounts.json"
    ));
    const NODE_CLEARED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/ops/accounts.cleared.json"
    ));
    const NODE_PROFILES: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/model/profiles.json"
    ));

    struct World {
        dir: tempfile::TempDir,
        home: Home,
        env: Env,
    }

    fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        std::fs::create_dir_all(home.root()).unwrap();
        std::fs::write(home.registry(), NODE_PROFILES).unwrap();
        World {
            dir,
            home,
            env: Env::default(),
        }
    }

    fn call(w: &World, method: &str, path: &str, body: Value) -> Reply {
        let emit = |_: Value| {};
        let ctx = Ctx {
            home: &w.home,
            env: &w.env,
            emit: &emit,
        };
        crate::ops::api(&ctx, &Call::new(method, path, body)).unwrap()
    }

    #[test]
    fn use_and_pin_write_the_bytes_node_writes() {
        let w = world();
        let file = w.home.root().join("accounts.json");
        let at = "2026-12-20T09:00:00.000Z";
        active::set_active(&w.home, "gramini", at, &base_dir()).unwrap();
        active::set_pin(&w.home, "/work/alpha", Some("gramini"), &base_dir()).unwrap();
        active::set_pin(&w.home, "/work/beta", Some("claude"), &base_dir()).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), NODE_ACCOUNTS);
        active::set_pin(&w.home, "/work/alpha", None, &base_dir()).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), NODE_CLEARED);
    }

    #[test]
    fn a_file_node_wrote_reads_back_and_the_api_keeps_its_pins() {
        let w = world();
        std::fs::write(w.home.root().join("accounts.json"), NODE_ACCOUNTS).unwrap();
        let body = call(&w, "GET", "use", Value::Null).unwrap();
        assert_eq!(body.get("active"), Some(&json!("gramini")));
        assert_eq!(body.get("since"), Some(&json!("2026-12-20T09:00:00.000Z")));
        assert_eq!(body.pointer("/pins/~1work~1beta"), Some(&json!("claude")));
    }

    #[test]
    fn an_unknown_account_is_refused_with_the_ones_that_exist() {
        let w = world();
        let error = call(&w, "POST", "use", json!({"name": "nope"})).unwrap_err();
        assert_eq!(error.message, "There is no account called \"nope\".");
        assert_eq!(
            error.hint.as_deref(),
            Some("One of: auto, claude, 2, chinese, gramini.")
        );
        assert!(!w.home.root().join("accounts.json").exists());
    }

    #[test]
    fn a_local_model_server_cannot_be_an_account() {
        let w = world();
        let error = call(&w, "POST", "use", json!({"name": "ml"})).unwrap_err();
        assert_eq!(
            error.message,
            "\"ml\" is a local model server, so it cannot be the account sessions start on."
        );
        assert!(
            error
                .hint
                .unwrap()
                .starts_with("It answers haiku-class work")
        );
    }

    #[test]
    fn pin_and_unpin_answer_with_dir_account_and_every_pin() {
        let w = world();
        let folder = w.dir.path().join("proj");
        std::fs::create_dir_all(&folder).unwrap();
        let dir = folder.to_string_lossy().into_owned();
        let pinned = call(&w, "POST", "pin", json!({"name": "gramini", "dir": dir})).unwrap();
        assert_eq!(pinned.get("account"), Some(&json!("gramini")));
        assert_eq!(
            pinned
                .pointer("/pins")
                .and_then(Value::as_object)
                .map(serde_json::Map::len),
            Some(1)
        );
        let mut gone = Call::new("DELETE", "pin", Value::Null);
        gone.query.push(("dir".into(), dir));
        let emit = |_: Value| {};
        let ctx = Ctx {
            home: &w.home,
            env: &w.env,
            emit: &emit,
        };
        let cleared = crate::ops::api(&ctx, &gone).unwrap().unwrap();
        assert_eq!(cleared.get("account"), Some(&Value::Null));
        assert_eq!(cleared.get("pins"), Some(&json!({})));
    }

    #[test]
    fn a_pin_needs_an_absolute_folder_and_an_account() {
        let w = world();
        assert!(call(&w, "POST", "pin", json!({"name": "gramini"})).is_err());
        assert!(
            call(
                &w,
                "POST",
                "pin",
                json!({"name": "gramini", "dir": "rel/x"})
            )
            .is_err()
        );
        assert!(call(&w, "POST", "pin", json!({"dir": "/tmp"})).is_err());
    }

    #[test]
    fn the_state_has_node_s_four_keys_in_order() {
        let w = world();
        let body = call(&w, "GET", "use", Value::Null).unwrap();
        let keys: Vec<&str> = body
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["active", "since", "pins", "shims"]);
        assert_eq!(body.get("active"), Some(&json!("claude")));
    }
}
