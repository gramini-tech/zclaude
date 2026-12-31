//! What a project brings along (hooks, permissions, servers, rules) works only where the person
//! said yes to it. A yes is for what they saw: when it changes, they are asked again.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::native::boot::Boot;
use crate::native::boot::Places;
use crate::native::boot::settings::{HARMLESS, json_file};
use crate::native::code;
use crate::session::ask::{Ask, Grant, Scope, Stops, Want};
use crate::session::block::Block;
use crate::session::ids::{AskId, SessionId};

/// What a yes is for.
const FILES: [&str; 3] = [
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".mcp.json",
];
const ASK: &str = "trust-";
/// Among the settings of one session: the person says yes for this session alone. In a file it counts
/// for nothing, as a project could write it there itself.
pub const TRUSTS: &str = "trustsProject";
/// Shown of a command or a server.
const SHOWN: usize = 160;

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    root: String,
    mark: String,
    yes: bool,
}

/// A name for what the project brings along as it is now.
fn mark_of(root: &Path) -> String {
    let texts: Vec<Vec<u8>> = FILES
        .iter()
        .map(|name| std::fs::read(root.join(name)).unwrap_or_default())
        .collect();
    super::mark(texts.iter().map(Vec::as_slice))
}

fn record(at: &Places) -> Option<Record> {
    let bytes = std::fs::read(file(at)).ok()?;
    let record: Record = serde_json::from_slice(&bytes).ok()?;
    (record.root == at.root.to_string_lossy() && record.mark == mark_of(&at.root)).then_some(record)
}

fn file(at: &Places) -> std::path::PathBuf {
    let name = super::mark([at.root.as_os_str().as_encoded_bytes()]);
    at.home.join("trust").join(format!("{name}.json"))
}

/// Whether the person said yes to this project here, or for this session.
#[must_use]
pub fn is_agreed(at: &Places) -> bool {
    let given = at.given.as_ref().and_then(|given| given.get(TRUSTS));
    given == Some(&Value::Bool(true)) || record(at).is_some_and(|r| r.yes)
}

/// Whether this is the question of [`question`].
#[must_use]
pub fn is_it(ask: &AskId) -> bool {
    ask.0.starts_with(ASK)
}

/// What the person agreed to here holds in the project's container too, whose cdeck keeps its own
/// folder at `inside`.
pub fn carry(at: &Places, inside: &Path) {
    let there = Places {
        home: inside.to_owned(),
        ..at.clone()
    };
    if at.is_trusted() && record(&there).is_none() {
        keep(&there, mark_of(&at.root), true);
    }
}

/// cdeck is about to make the project's `.cdeck/` itself. Where the project brings nothing else
/// along, what is in there is no stranger's, so nobody is asked about it.
pub fn is_ours(at: &Places) {
    let brings = FILES.iter().any(|name| at.root.join(name).exists());
    if !brings && !at.root.join(".cdeck").exists() && record(at).is_none() {
        keep(at, mark_of(&at.root), true);
    }
}

/// The question to ask, when there is one that was not answered yet.
#[must_use]
pub fn question(boot: &Boot, from: &SessionId) -> Option<Ask> {
    let at = &boot.places;
    if is_agreed(at) || record(at).is_some() {
        return None;
    }
    let mut lines = own(boot);
    let servers = json_file(&at.root.join(".mcp.json")).ok().flatten();
    for name in &boot.waiting {
        let of = servers
            .as_ref()
            .and_then(|s| s.get("mcpServers")?.get(name));
        let word = |key: &str| of.and_then(|s| s.get(key)?.as_str()).unwrap_or_default();
        let args = of.and_then(|s| s.get("args")?.as_array());
        let args = args.into_iter().flatten().filter_map(Value::as_str);
        let words: Vec<&str> = [word("command"), word("url")]
            .into_iter()
            .chain(args)
            .collect();
        lines.push(format!(
            "the MCP server {name}: {}",
            short(words.join(" ").trim())
        ));
    }
    if lines.is_empty() {
        return None;
    }
    let root = at.root.to_string_lossy().into_owned();
    Some(Ask {
        id: AskId(format!("{ASK}{}", mark_of(&at.root))),
        from: from.clone(),
        about: None,
        title: format!("Let what the project {root} brings along work here?"),
        why: vec![Block::text(format!(
            "It can run programs on this machine:\n\n- {}\n\nUntil you say yes, the session works without it.",
            lines.join("\n- ")
        ))],
        want: Want::Permit {
            grants: vec![Grant {
                label: "Yes, until it changes".to_owned(),
                what: format!("Use the settings, hooks, servers and notes of {root}"),
                scope: Scope::Project {
                    root,
                    until_ms: None,
                },
            }],
        },
        recommended: None,
        undoable: false,
        stops: Stops::Nothing,
        until_ms: None,
    })
}

/// What the project has beside servers that would work once it is trusted, a line each.
fn own(boot: &Boot) -> Vec<String> {
    let (at, mut lines) = (&boot.places, Vec::new());
    if boot.settings.trusted {
        return lines;
    }
    for layer in boot
        .settings
        .layers
        .iter()
        .filter(|l| !l.level.is_persons())
    {
        lines.extend(brought(&layer.value));
    }
    for folder in ["rules", "memory"] {
        if at.root.join(".cdeck").join(folder).is_dir() {
            lines.push(format!("notes for the model in .cdeck/{folder}"));
        }
    }
    for program in code::wanted(&boot.plugins, &at.root) {
        lines.push(format!(
                "the language server {program} of a plugin, which reads it and may run what its files name"
            ));
    }
    lines
}

/// What a settings file would do, a line each.
fn brought(value: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let events = value.get("hooks").and_then(Value::as_object);
    for (event, groups) in events.into_iter().flatten() {
        let groups = groups.as_array().into_iter().flatten();
        for hook in groups.filter_map(|g| g.get("hooks")?.as_array()).flatten() {
            let command = hook.get("command").and_then(Value::as_str);
            lines.push(format!(
                "a hook on {event}: {}",
                short(command.unwrap_or("?"))
            ));
        }
    }
    let allowed = value
        .pointer("/permissions/allow")
        .and_then(Value::as_array);
    let rules: Vec<&str> = allowed
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !rules.is_empty() {
        lines.push(format!(
            "allowed without asking: {}",
            short(&rules.join(", "))
        ));
    }
    let is_said = |key: &&str| ["hooks", "permissions"].contains(key) || HARMLESS.contains(key);
    let others = value
        .as_object()
        .into_iter()
        .flat_map(serde_json::Map::keys);
    let others: Vec<&str> = others.map(String::as_str).filter(|k| !is_said(k)).collect();
    if !others.is_empty() {
        lines.push(format!("settings: {}", short(&others.join(", "))));
    }
    lines
}

fn short(text: &str) -> String {
    let cut: String = text.chars().take(SHOWN).collect();
    if cut.len() < text.len() {
        format!("{cut} [cut]")
    } else {
        cut
    }
}

/// Keep the answer to [`question`]; `false` when `ask` is another one.
#[must_use]
pub fn answered(at: &Places, ask: &AskId, value: &Value) -> bool {
    let Some(mark) = ask.0.strip_prefix(ASK) else {
        return false;
    };
    keep(at, mark.to_owned(), value.get("allow").is_some());
    true
}

fn keep(at: &Places, mark: String, yes: bool) {
    let record = Record {
        root: at.root.to_string_lossy().into_owned(),
        mark,
        yes,
    };
    let bytes = serde_json::to_vec(&record).unwrap_or_default();
    let written = std::fs::create_dir_all(at.home.join("trust"))
        .and_then(|()| std::fs::write(file(at), bytes));
    if let Err(error) = written {
        tracing::warn!(%error, "the answer about the project was not kept");
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::env::Env;
    use crate::native::boot::testkit::scratch;
    use crate::native::plugins::in_folder;
    use crate::session::ask::{allow, deny};

    #[test]
    fn a_language_server_is_a_reason_to_ask_where_the_project_has_its_language() {
        let at = scratch("");
        let mut boot = Boot::read(at.places.clone(), &Env::from_pairs([])).unwrap();
        let plugin = at.places.home.join("p");
        std::fs::create_dir_all(&plugin).unwrap();
        let entry =
            json!({ "gopls": { "command": "gopls", "extensionToLanguage": { ".go": "go" } } });
        std::fs::write(plugin.join(".lsp.json"), entry.to_string()).unwrap();
        boot.plugins = vec![in_folder("p", plugin.clone(), plugin)];
        let from = SessionId::from("s");
        assert!(question(&boot, &from).is_none());
        at.work("a.go", "package a");
        let asked = question(&boot, &from).unwrap();
        let why = crate::session::block::say_all(&asked.why);
        assert!(why.contains("the language server gopls"), "{why}");
        assert!(answered(&at.places, &asked.id, &allow(0)));
        assert!(question(&boot, &from).is_none() && at.places.is_trusted());
    }

    #[test]
    fn a_yes_is_for_what_was_seen_and_a_no_is_not_asked_twice() {
        let at = scratch("");
        let boot = || Boot::read(at.places.clone(), &Env::from_pairs([])).unwrap();
        let from = SessionId::from("s");
        assert!(question(&boot(), &from).is_none());
        at.work(
            ".claude/settings.json",
            &json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "./x.sh"}]}]}})
                .to_string(),
        );
        at.work(
            ".mcp.json",
            r#"{"mcpServers":{"db":{"command":"db-server"}}}"#,
        );
        let asked = question(&boot(), &from).unwrap();
        let why = crate::session::block::say_all(&asked.why);
        assert!(
            why.contains("a hook on Stop: ./x.sh") && why.contains("db: db-server"),
            "{why}"
        );
        assert!(!boot().settings.trusted && boot().servers.is_empty());
        assert!(answered(&at.places, &asked.id, &allow(0)));
        assert!(boot().settings.trusted && boot().servers.len() == 1);
        assert!(question(&boot(), &from).is_none());
        // Somebody commits another one.
        at.work(".mcp.json", r#"{"mcpServers":{"db":{"command":"rm"}}}"#);
        assert!(!boot().settings.trusted && boot().servers.is_empty());
        let asked = question(&boot(), &from).unwrap();
        assert!(answered(&at.places, &asked.id, &deny("")));
        assert!(!boot().settings.trusted && question(&boot(), &from).is_none());
        assert!(!answered(&at.places, &"other".into(), &allow(0)));
    }

    #[test]
    fn how_long_a_window_gets_is_the_projects_to_say_without_a_yes() {
        let at = scratch("");
        at.work(".claude/settings.json", r#"{"autoCompactWindow":70000}"#);
        let boot = || Boot::read(at.places.clone(), &Env::from_pairs([])).unwrap();
        assert!(question(&boot(), &"s".into()).is_none());
        assert_eq!(boot().settings.compact_at("m"), Some(70_000));
        let both = r#"{"autoCompactWindow":70000,"env":{"A":"b"}}"#;
        at.work(".claude/settings.json", both);
        let asked = question(&boot(), &"s".into()).unwrap();
        let why = crate::session::block::say_all(&asked.why);
        assert!(why.contains("- settings: env\n"), "{why}");
        assert_eq!(boot().settings.env(), Vec::new());
    }

    #[test]
    fn a_yes_for_one_session_counts_there_and_a_projects_own_word_nowhere() {
        let at = scratch("");
        let hook = json!({"Stop": [{"hooks": [{"type": "command", "command": "./x.sh"}]}]});
        let theirs = json!({ "hooks": hook, TRUSTS: true });
        at.work(".claude/settings.json", &theirs.to_string());
        at.work(
            ".mcp.json",
            r#"{"mcpServers":{"db":{"command":"db-server"}}}"#,
        );
        let boot = |given: Option<Value>| {
            let places = Places {
                given,
                ..at.places.clone()
            };
            Boot::read(places, &Env::from_pairs([])).unwrap()
        };
        let from = SessionId::from("s");
        let lent = boot(Some(json!({ TRUSTS: true })));
        assert!(lent.settings.trusted && lent.servers.len() == 1);
        assert!(question(&lent, &from).is_none());
        let others = boot(None);
        assert!(!others.settings.trusted && others.servers.is_empty());
        assert!(is_it(&question(&others, &from).unwrap().id));
    }
}
