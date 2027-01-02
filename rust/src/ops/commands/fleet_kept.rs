//! What `cdeck fleet` says of what the fleet keeps: the files of Claude Code, the copy at Google,
//! and what is known outside it.

use serde_json::Value;

use super::fleet::rows;
use super::text;

/// How it stands with the settings, skills and memory of Claude Code.
pub(super) fn of_files(files: &Value) -> Vec<String> {
    let number = |key: &str| files.get(key).and_then(Value::as_u64).unwrap_or(0);
    let wanted = Some(number("wants"))
        .filter(|wants| *wants > 0)
        .map(|wants| {
            let much = number("bytes").div_ceil(1 << 20);
            format!("On their way here: {wants} shared files, {much} MB.")
        });
    let hindered = rows(files, "hindered").into_iter();
    let hindered =
        hindered.filter_map(|why| Some(format!("Not the same here: {}.", why.as_str()?)));
    let beside = rows(files, "beside").into_iter().map(|one| {
        let (name, of, file) = (text(&one, "name"), text(&one, "of"), text(&one, "file"));
        format!("{name} was changed on two machines. What {of} had is in ~/.claude/{file}.")
    });
    wanted.into_iter().chain(hindered).chain(beside).collect()
}

/// What the chat with the sessions takes of this machine's disk.
fn of_inbox(fleet: &Value) -> Option<String> {
    let bytes = fleet.get("inbox_bytes").and_then(Value::as_u64)?;
    let much = bytes >> 20;
    (much > 0).then(|| format!("The inbox takes {much} MB on this machine."))
}

/// How it stands with the copy at Google.
fn of_copy(fleet: &Value) -> Vec<String> {
    let Some(copy) = fleet.get("copy").filter(|copy| copy.is_object()) else {
        return Vec::new();
    };
    let of = format!("{} for {}", text(copy, "called"), text(copy, "email"));
    let fault = text(copy, "fault");
    let says = match (fault, copy.get("kept_ms").and_then(Value::as_i64)) {
        ("", Some(_)) => format!("Kept in {of}."),
        ("", None) => format!("Nobody has said yet whether it is kept in {of}."),
        _ => format!("Not kept in {of}: {fault}."),
    };
    let has_ended = copy.get("has_ended") == Some(&Value::Bool(true));
    let cure = has_ended.then(|| {
        let at = text(copy, "at");
        format!("Sign in to Google again, once for all: cdeck fleet {at}")
    });
    std::iter::once(says).chain(cure).collect()
}

/// What every session finds on every machine.
fn held(fleet: &Value) -> Vec<String> {
    let keys = rows(fleet, "keys");
    let keys: Vec<&str> = keys.iter().filter_map(Value::as_str).collect();
    let servers = rows(fleet, "servers");
    let servers: Vec<&str> = servers.iter().map(|one| text(one, "name")).collect();
    let both = [("Keys for commands", keys), ("MCP servers", servers)];
    let both = both.into_iter().filter(|(_, names)| !names.is_empty());
    both.map(|(what, names)| format!("{what}: {}.", names.join(", ")))
        .collect()
}

/// The keys that a machine which was taken out still has. A login among them is renewed by itself.
fn outside(fleet: &Value) -> Option<String> {
    let known = rows(fleet, "known_outside");
    let is_key = |what: &&str| !what.contains("login/");
    let keys: Vec<&str> = known
        .iter()
        .map(|one| text(one, "what"))
        .filter(is_key)
        .collect();
    let by = known.first().map(|one| text(one, "by").to_owned())?;
    (!keys.is_empty()).then(|| {
        format!(
            "{by} was taken out and still knows {}. Replace them.",
            keys.join(", ")
        )
    })
}

/// All that it keeps beside the files of Claude Code, and where.
pub(super) fn kept(fleet: &Value) -> Vec<String> {
    let mut says = held(fleet);
    says.extend(of_inbox(fleet));
    says.extend(of_copy(fleet));
    says.extend(outside(fleet));
    says
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_copy_at_google_is_called_kept_only_when_somebody_said_so() {
        let of = |kept_ms: Value, fault: Value, has_ended: bool| {
            let copy = json!({ "at": "drive", "called": "Google Drive", "email": "me@example.com", "kept_ms": kept_ms, "fault": fault, "has_ended": has_ended });
            of_copy(&json!({ "copy": copy })).join(" ")
        };
        assert!(of(json!(5), Value::Null, false).starts_with("Kept in Google Drive"));
        assert!(of(Value::Null, Value::Null, false).starts_with("Nobody has said"));
        let ended = of(json!(5), json!("it has ended"), true);
        assert!(
            ended.starts_with("Not kept in") && ended.contains("cdeck fleet drive"),
            "{ended}"
        );
        assert!(!of(json!(5), json!("it is full"), false).contains("cdeck fleet drive"));
        assert_eq!(of_copy(&json!({ "copy": null })), Vec::<String>::new());
    }
}
