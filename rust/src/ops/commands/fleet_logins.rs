//! What `cdeck fleet` says of the accounts' logins and of the cdeck on each machine.

use serde_json::Value;

use super::fleet::rows;
use super::text;
use crate::accounts::probe::ends_soon;
use crate::model::time::{now_ms, span};

pub(super) fn label_of(machines: &[Value], id: &str) -> String {
    let one = machines.iter().find(|one| text(one, "id") == id);
    one.map_or_else(|| id.to_owned(), |one| text(one, "label").to_owned())
}

/// Which cdeck runs where, if it is not the same everywhere.
fn versions(machines: &[Value]) -> Option<String> {
    let known = machines.iter().filter_map(|one| {
        let version = one.get("is")?.get("version")?.as_str()?;
        Some((text(one, "label"), version))
    });
    let known: Vec<(&str, &str)> = known.collect();
    let differ = known
        .windows(2)
        .any(|two| matches!(two, [a, b] if a.1 != b.1));
    let each = known
        .iter()
        .map(|(label, version)| format!("{label} {version}"));
    let each: Vec<String> = each.collect();
    differ.then(|| format!("Not the same cdeck everywhere: {}.", each.join(", ")))
}

/// How it stands with one account's login.
fn of_login(login: &Value, machines: &[Value], now: i64) -> String {
    let at = |key: &str| login.get(key).and_then(Value::as_i64);
    let ago = |ms: i64| span(ms.abs_diff(now));
    let name = text(login, "name");
    let ended = text(login, "ended");
    if !ended.is_empty() {
        return format!("{name}: needs a new sign-in ({ended}). cdeck fleet sign-in");
    }
    let is_renewed = login.get("renewed").and_then(Value::as_u64) > Some(0);
    let how = if is_renewed { "renewed" } else { "signed in" };
    let by = label_of(machines, text(login, "by"));
    let since = at("from_ms").map_or_else(String::new, |from| format!(" {} ago", ago(from)));
    let good = at("until_ms").map_or_else(String::new, |until| {
        let is = if until > now {
            "good for"
        } else {
            "ended since"
        };
        format!(", {is} {}", ago(until))
    });
    let ends = at("ends_ms").map_or_else(String::new, |ends| end_of_sign_in(ends, now));
    format!("{name}: {how}{since} by {by}{good}{ends}")
}

/// When the person has to sign in again, which no renewal puts off.
fn end_of_sign_in(ends: i64, now: i64) -> String {
    let left = span(u64::try_from(ends - now).unwrap_or_default());
    let to_do = if ends_soon(ends, now) {
        "; sign in again before that: cdeck fleet sign-in"
    } else {
        ""
    };
    format!(". The sign-in ends in {left}{to_do}")
}

/// The machines that differ, and each login.
pub(super) fn logins(fleet: &Value, machines: &[Value]) -> Vec<String> {
    let now = now_ms();
    let logins = rows(fleet, "logins");
    let each = logins.iter().map(|login| of_login(login, machines, now));
    versions(machines).into_iter().chain(each).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_login_says_who_renewed_it_and_machines_say_when_they_differ() {
        const HOUR: i64 = 3_600_000;
        let machine = |id: &str, version: &str| json!({ "id": id, "label": format!("{id}-room"), "is": { "version": version } });
        let machines = [machine("a", "1.0.0"), machine("b", "1.0.1")];
        let differ = versions(&machines).unwrap();
        assert!(differ.ends_with("a-room 1.0.0, b-room 1.0.1."), "{differ}");
        assert_eq!(versions(&machines[..1]), None);
        let mut login = json!({ "name": "work", "by": "b", "from_ms": 7 * HOUR, "until_ms": 15 * HOUR, "renewed": 3 });
        let at_ten = |login: &Value| of_login(login, &machines, 10 * HOUR);
        assert_eq!(
            at_ten(&login),
            "work: renewed 3 h ago by b-room, good for 5 h"
        );
        login["ends_ms"] = json!((10 + 20 * 24) * HOUR);
        assert_eq!(
            at_ten(&login),
            "work: renewed 3 h ago by b-room, good for 5 h. The sign-in ends in 20 days"
        );
        login["ends_ms"] = json!((10 + 23) * HOUR);
        assert!(
            at_ten(&login)
                .ends_with("ends in 23 h; sign in again before that: cdeck fleet sign-in")
        );
        login["ends_ms"] = Value::Null;
        login["until_ms"] = Value::Null;
        login["renewed"] = json!(0);
        assert_eq!(at_ten(&login), "work: signed in 3 h ago by b-room");
        login["ended"] = json!("revoked");
        assert!(at_ten(&login).starts_with("work: needs a new sign-in (revoked)"));
    }
}
