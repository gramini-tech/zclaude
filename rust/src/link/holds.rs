//! What the fleet holds beside accounts: the keys that commands get as variables, and the MCP
//! servers. Both are given once, on any machine.

use std::sync::Arc;

use serde_json::{Value, json};

use super::Links;
use super::calls::text;
use crate::accounts::login_flow;
use crate::accounts::servers::kept_at;
use crate::fleet::entries::{Entries, Kind, Login, NEVER};
use crate::fleet::variables;
use crate::model::api::{ApiError, Reply};
use crate::model::logger::redact_shown;
use crate::native::mcp::own;
use crate::router::server::Router;

/// The names of the keys. A value is never told.
pub(super) fn keys(entries: &Entries) -> Value {
    let all = entries.all::<Value>(Kind::Var);
    all.map(|(name, _)| name).collect()
}

/// Each server, by what it is and whether somebody signed in to it.
pub(super) fn servers(entries: &Entries) -> Value {
    let one = |(name, entry): (&str, Value)| {
        let url = text(&entry, "url").filter(|url| !url.contains("${"));
        let signed = url.map(|url| {
            let login: Option<Login> = entries.get(&kept_at(url));
            login.is_some_and(|login| login.ended.is_none())
        });
        let flow = url.and_then(|url| login_flow::view(&format!("{}{url}", login_flow::SERVER)));
        json!({ "name": name, "is": is(&entry), "url": url, "signed": signed, "flow": flow })
    };
    entries.all(Kind::McpServer).map(one).collect()
}

/// Each account's login: who had it last, since when it holds and how long. Never the login itself.
pub(super) fn logins(entries: &Entries) -> Value {
    let all = entries.all::<Login>(Kind::Login).map(|(name, login)| {
        let entry = entries.0.get(&Kind::Login.of(name));
        json!({
            "name": name, "by": entry.map(|entry| &entry.by), "from_ms": login.from_ms,
            "until_ms": (login.until_ms != NEVER).then_some(login.until_ms),
            "renewed": login.renewed, "ended": login.ended, "ends_ms": login.grant.get("endsAtMs"),
        })
    });
    all.collect()
}

/// A server in a few words: its address, or the program that it is. What may be a key is left out:
/// the variables beside them, what follows a `?`, and the value of an option.
fn is(entry: &Value) -> String {
    let address = text(entry, "url").or_else(|| text(entry, "kit"));
    let address = address.and_then(|all| all.split('?').next());
    address.map_or_else(|| program(entry), ToOwned::to_owned)
}

fn program(entry: &Value) -> String {
    let args = entry.get("args").and_then(Value::as_array);
    let args = args.into_iter().flatten().filter_map(Value::as_str);
    let words = text(entry, "command").into_iter().chain(args);
    let shown = words.scan(false, |is_a_value, word| {
        let is_option = word.starts_with("--");
        let (name, value) = word.split_once('=').unwrap_or((word, ""));
        let shown = if *is_a_value && !is_option {
            "…"
        } else {
            name
        };
        *is_a_value = is_option && value.is_empty();
        Some(shown)
    });
    redact_shown(&shown.collect::<Vec<_>>().join(" "))
}

impl Links {
    /// Keep a key for commands, or without a value remove it.
    pub(super) async fn key(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        let name = text(body, "name").unwrap_or_default();
        if let Some(fault) = variables::fault_in(name) {
            return Err(ApiError::invalid(fault));
        }
        let value = text(body, "value").map(Value::from);
        let is_kept = value.is_some();
        self.holds(router, Kind::Var, name, value).await?;
        Ok(json!({ "name": name, "kept": is_kept }))
    }

    /// Put the server at an address on every machine's list, or without one take it off.
    pub(super) async fn server(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        let name = text(body, "name").ok_or_else(|| ApiError::invalid("Name the server."))?;
        let entry = text(body, "url").map(|url| json!({ "type": "http", "url": url }));
        if let Some(entry) = &entry {
            own::may_be(name, entry).map_err(ApiError::invalid)?;
        }
        let is_kept = entry.is_some();
        self.holds(router, Kind::McpServer, name, entry).await?;
        Ok(json!({ "name": name, "kept": is_kept }))
    }

    async fn holds(
        self: &Arc<Self>,
        router: &Arc<Router>,
        kind: Kind,
        name: &str,
        value: Option<Value>,
    ) -> Result<(), ApiError> {
        let is_there = self.kept().is_some_and(|kept| {
            let now: Option<Value> = kept.held.entries.get(&kind.of(name));
            now.is_some()
        });
        if value.is_none() && !is_there {
            return Err(ApiError::not_found(format!("The fleet has no {name}.")));
        }
        let done = self.change(router, vec![(kind.of(name), value)]).await;
        done.map(|_| ()).map_err(ApiError::internal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_surface_is_told_names_and_never_a_key() {
        let mut entries = Entries::default();
        let mut put = |kind: Kind, name: &str, value: Value| {
            entries.put(kind.of(name), Some(value), "m", 1);
        };
        put(Kind::Var, "MAPS_KEY", json!("invented-secret"));
        let env = json!({ "KEY": "invented-secret" });
        put(
            Kind::McpServer,
            "db",
            json!({ "command": "db", "args": ["-x", "a", "--key", "invented-secret", "--k=invented-secret"], "env": env }),
        );
        let headers = json!({ "authorization": "invented-secret" });
        let web = json!({ "url": "https://a.example/mcp?v=1", "headers": headers });
        put(Kind::McpServer, "web", web);
        put(Kind::McpServer, "known", json!({ "kit": "known" }));
        let login = |until_ms: i64| json!({ "grant": { "accessToken": "invented-secret", "endsAtMs": 90 }, "until_ms": until_ms, "from_ms": 5, "sign_in": 1, "renewed": 2 });
        put(Kind::Login, "work", login(9));
        put(Kind::Login, "always", login(NEVER));
        let held = logins(&entries);
        assert!(!held.to_string().contains("invented-secret"));
        let row = json!({ "name": "work", "by": "m", "from_ms": 5, "until_ms": 9, "renewed": 2, "ended": null, "ends_ms": 90 });
        assert_eq!((&held[1], &held[0]["until_ms"]), (&row, &Value::Null));
        assert_eq!(keys(&entries), json!(["MAPS_KEY"]));
        let said = servers(&entries);
        assert!(!said.to_string().contains("invented-secret"));
        let of = |name: &str| {
            let all = said.as_array().unwrap();
            all.iter().find(|one| one["name"] == name).unwrap().clone()
        };
        assert_eq!(
            (&of("db")["is"], &of("db")["signed"]),
            (&json!("db -x a --key … --k"), &Value::Null)
        );
        assert_eq!(
            (&of("web")["is"], &of("web")["signed"]),
            (&json!("https://a.example/mcp"), &json!(false))
        );
        assert_eq!(of("known")["is"], "known");
    }
}
