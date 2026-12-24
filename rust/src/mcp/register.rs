//! `cdeck setup mcp [--remove] [--default]`: put the `cdeck` MCP server and the
//! `antigravity-research` subagent into Claude Code's config of every cdeck profile
//! (`<dir>/.claude.json` and `<dir>/agents/`), and into the default login's (`~/.claude.json`,
//! `~/.claude/agents/`) only when the owner passes `--default`, since those files are the
//! owner's own. Installing twice changes nothing; `--remove` takes off exactly what was put on:
//! the server entry named `cdeck` that runs `<binary> mcp`, and the agent file that carries
//! cdeck's marker.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::server::{SERVER_NAME, TOOL};
use crate::model::cli::{self, CliError, Outcome, Parsed};
use crate::model::env::Env;
use crate::model::jsonc::{Edit, edit_path};
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::model::store;

/// The key in `mcpServers`.
pub const SERVER_KEY: &str = SERVER_NAME;
/// The subagent's file name under `agents/`.
pub const AGENT_FILE: &str = "antigravity-research.md";
/// Proves an agent file is cdeck's to replace or remove.
const MARKER: &str =
    "<!-- cdeck: written by `cdeck setup mcp`; `cdeck setup mcp --remove` takes it off -->";

/// What happened to one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Written,
    Unchanged,
    Removed,
    /// The name is taken by something that is not cdeck's: left alone.
    Foreign,
}

/// A Claude Code config location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub label: String,
    pub claude_json: PathBuf,
    pub agents_dir: PathBuf,
    /// Whether the location is the owner's own default login.
    pub default_login: bool,
}

/// What was done at one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub label: String,
    /// `None`: the target's directory does not exist yet.
    pub server: Option<Change>,
    pub agent: Option<Change>,
}

/// The subagent definition. Its one tool is the MCP tool; it runs on the cheapest model since
/// it only relays.
#[must_use]
pub fn agent_text() -> String {
    format!(
        "---\n\
name: antigravity-research\n\
description: \"Hand research to Google Antigravity when it can be phrased as one self-contained question (how a library or API works, a survey of options, a read through a codebase or its docs). Give it the whole question and every fact it needs; it sees nothing else of this conversation. Slow: a task takes minutes.\"\n\
tools: mcp__{SERVER_NAME}__{TOOL}\n\
model: haiku\n\
---\n\
{MARKER}\n\
\n\
You relay one task to Google Antigravity and return what it answers.\n\
\n\
1. Call `{TOOL}` once. Put the complete task in `prompt`: the question, the paths, names and constraints it depends on, and the form the answer should take. Antigravity has none of the conversation, so anything you leave out it cannot know.\n\
2. Use `mode` \"research\" to investigate and answer, or \"plan\" when asked for a plan. Set `cwd` to the project directory when the task is about its files.\n\
3. Return Antigravity's answer as it is, then the transcript path from the result on its own line. Do not add findings of your own.\n\
4. When the tool reports that a sign-in is needed, say so with the instruction it gives and stop. Do not retry.\n\
5. When it fails for another reason, report the failure plainly. Do not call the tool again with the same prompt.\n"
    )
}

/// The agent file's text, as a type the setup code and its tests share.
pub struct AgentFile;

impl AgentFile {
    #[must_use]
    pub fn text() -> String {
        agent_text()
    }

    #[must_use]
    pub fn is_ours(text: &str) -> bool {
        text.contains(MARKER)
    }
}

fn server_entry(program: &Path) -> Value {
    json!({ "type": "stdio", "command": program.to_string_lossy(), "args": ["mcp"], "env": {} })
}

/// Whether an `mcpServers` value is the entry this setup writes (whatever binary path it names).
pub(crate) fn is_our_entry(value: &Value) -> bool {
    value.get("args") == Some(&json!(["mcp"])) && value.get("command").is_some_and(Value::is_string)
}

fn user_home(env: &Env) -> PathBuf {
    env.pick("HOME")
        .map(PathBuf::from)
        .or_else(crate::model::paths::real_home)
        .unwrap_or_default()
}

/// The config locations to act on: each cdeck profile's own directory, and the default
/// login's when `with_default`.
#[must_use]
pub fn targets(home: &Home, env: &Env, with_default: bool) -> Vec<Target> {
    let (registry, _warnings) = Registry::read(
        &home.registry(),
        &std::env::current_dir().unwrap_or_default(),
    );
    let mut out: Vec<Target> = registry
        .sorted()
        .into_iter()
        .filter_map(|profile| {
            let dir = PathBuf::from(profile.dir()?);
            Some(Target {
                label: format!("profile {}", profile.name),
                claude_json: dir.join(".claude.json"),
                agents_dir: dir.join("agents"),
                default_login: false,
            })
        })
        .collect();
    if with_default {
        let user = user_home(env);
        out.push(Target {
            label: "the default login".to_owned(),
            claude_json: user.join(".claude.json"),
            agents_dir: user.join(".claude").join("agents"),
            default_login: true,
        });
    }
    out
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn write(path: &Path, text: &str, mode: u32) -> Result<(), String> {
    store::write_text_atomic(path, text, mode).map_err(|e| format!("{}: {e}", path.display()))
}

fn set_server(target: &Target, program: &Path) -> Result<Change, String> {
    let before = read(&target.claude_json).unwrap_or_default();
    let path = ["mcpServers", SERVER_KEY];
    if let Some(existing) = crate::model::jsonc::parse(&before)
        .and_then(|v| v.pointer(&format!("/mcpServers/{SERVER_KEY}")).cloned())
        && !is_our_entry(&existing)
    {
        return Ok(Change::Foreign);
    }
    let raw = server_entry(program).to_string();
    let (text, edit) = edit_path(&before, &path, Some(&raw));
    if edit == Edit::Unchanged {
        // Either already as asked, or not a JSON object (a file we will not overwrite).
        return if before.trim().is_empty() || crate::model::jsonc::parse(&before).is_some() {
            Ok(Change::Unchanged)
        } else {
            Err(format!(
                "{} is not JSON; left alone",
                target.claude_json.display()
            ))
        };
    }
    write(&target.claude_json, &text, 0o600)?;
    Ok(Change::Written)
}

fn unset_server(target: &Target) -> Result<Change, String> {
    let Some(before) = read(&target.claude_json) else {
        return Ok(Change::Unchanged);
    };
    let Some(existing) = crate::model::jsonc::parse(&before)
        .and_then(|v| v.pointer(&format!("/mcpServers/{SERVER_KEY}")).cloned())
    else {
        return Ok(Change::Unchanged);
    };
    if !is_our_entry(&existing) {
        return Ok(Change::Foreign);
    }
    let (text, edit) = edit_path(&before, &["mcpServers", SERVER_KEY], None);
    if edit == Edit::Removed {
        write(&target.claude_json, &text, 0o600)?;
        return Ok(Change::Removed);
    }
    Ok(Change::Unchanged)
}

fn set_agent(target: &Target) -> Result<Change, String> {
    let path = target.agents_dir.join(AGENT_FILE);
    let text = agent_text();
    match read(&path) {
        Some(current) if current == text => Ok(Change::Unchanged),
        Some(current) if !AgentFile::is_ours(&current) => Ok(Change::Foreign),
        _ => {
            write(&path, &text, 0o644)?;
            Ok(Change::Written)
        }
    }
}

fn unset_agent(target: &Target) -> Result<Change, String> {
    let path = target.agents_dir.join(AGENT_FILE);
    match read(&path) {
        None => Ok(Change::Unchanged),
        Some(current) if !AgentFile::is_ours(&current) => Ok(Change::Foreign),
        Some(_) => {
            std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(Change::Removed)
        }
    }
}

/// Put the server and the agent into `target`. A location whose directory does not exist yet
/// (a login not made) is skipped, never conjured.
///
/// # Errors
///
/// A file could not be written, or `.claude.json` is not JSON.
pub fn install(target: &Target, program: &Path) -> Result<Report, String> {
    let exists = target.claude_json.parent().is_some_and(Path::is_dir);
    if !exists {
        return Ok(Report {
            label: target.label.clone(),
            server: None,
            agent: None,
        });
    }
    Ok(Report {
        label: target.label.clone(),
        server: Some(set_server(target, program)?),
        agent: Some(set_agent(target)?),
    })
}

/// Take exactly what [`install`] wrote out of `target`.
///
/// # Errors
///
/// A file could not be rewritten.
pub fn remove(target: &Target) -> Result<Report, String> {
    Ok(Report {
        label: target.label.clone(),
        server: Some(unset_server(target)?),
        agent: Some(unset_agent(target)?),
    })
}

/// [`install`] into every profile of `home`.
///
/// # Errors
///
/// A profile's file could not be written.
pub fn install_everywhere(home: &Home, env: &Env, program: &Path) -> Result<(), String> {
    targets(home, env, false)
        .iter()
        .try_for_each(|target| install(target, program).map(|_| ()))
}

fn say(report: &Report) {
    let word = |c: Option<Change>| match c {
        None => "directory not found, skipped",
        Some(Change::Written) => "written",
        Some(Change::Unchanged) => "already as wanted",
        Some(Change::Removed) => "removed",
        Some(Change::Foreign) => "something else of that name is there, left alone",
    };
    cli::info(&format!(
        "  {}: MCP server {}; subagent {}.",
        report.label,
        word(report.server),
        word(report.agent)
    ));
}

/// `cdeck setup mcp [--remove] [--default]`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    if parsed.arg(1).is_some() {
        return Err(CliError::usage(
            "`cdeck setup mcp` takes only --remove and --default.",
        ));
    }
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let removing = parsed.flag("remove");
    let program = std::env::current_exe()
        .map_err(|e| CliError::internal(format!("cannot tell which cdeck to register: {e}")))?;
    let found = targets(&home, env, parsed.flag("default"));
    for target in &found {
        let done = if removing {
            remove(target)
        } else {
            install(target, &program)
        };
        say(&done.map_err(CliError::internal)?);
    }
    if !parsed.flag("default") {
        cli::info("  The default login's files are yours: add --default to include them.");
    }
    if removing {
        cli::success("The cdeck MCP server and the antigravity-research subagent are off.");
    } else {
        cli::success(&format!(
            "Claude Code gets the tool mcp__{SERVER_NAME}__{TOOL} and the antigravity-research subagent in new sessions."
        ));
    }
    Ok(cli::exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEIRS: &str = "{\n  // the owner's own file\n  \"numStartups\": 3,\n  \"mcpServers\": {\n    \"other\": { \"command\": \"x\" }\n  },\n  \"projects\": {}\n}\n";

    /// A scratch machine: a cdeck home with two profiles (one whose directory exists, one
    /// not yet logged in) and a default login's files.
    struct Bed {
        dir: tempfile::TempDir,
        home: Home,
        env: Env,
    }

    impl Bed {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let home = Home::at(root.join(".cdeck"));
            let made = root.join("work-home");
            std::fs::create_dir_all(&made).unwrap();
            std::fs::write(made.join(".claude.json"), THEIRS).unwrap();
            let mut registry = Registry::default();
            for (name, dir) in [("work", made.clone()), ("fresh", root.join("fresh-home"))] {
                registry
                    .put(
                        &json!({ "name": name, "provider": "anthropic", "dir": dir }),
                        "2026-12-21T00:00:00Z",
                        root,
                        None,
                    )
                    .unwrap();
            }
            std::fs::create_dir_all(home.root()).unwrap();
            registry.write(&home.registry()).unwrap();
            std::fs::create_dir_all(root.join(".claude")).unwrap();
            std::fs::write(root.join(".claude.json"), "{\"theirs\": true}\n").unwrap();
            let env = Env::from_pairs([("HOME", root.to_str().unwrap())]);
            Self { dir, home, env }
        }

        fn work_target(&self) -> Target {
            targets(&self.home, &self.env, false)
                .into_iter()
                .find(|t| t.label == "profile work")
                .unwrap()
        }

        fn work(&self) -> PathBuf {
            self.dir.path().join("work-home")
        }
    }

    fn program() -> PathBuf {
        PathBuf::from("/opt/cdeck/cdeck")
    }

    #[test]
    fn the_default_login_is_a_target_only_when_asked() {
        let bed = Bed::new();
        let plain = targets(&bed.home, &bed.env, false);
        assert_eq!(plain.len(), 2);
        assert!(plain.iter().all(|t| !t.default_login));
        let with = targets(&bed.home, &bed.env, true);
        assert_eq!(with.len(), 3);
        assert_eq!(with[2].claude_json, bed.dir.path().join(".claude.json"));
        assert_eq!(with[2].agents_dir, bed.dir.path().join(".claude/agents"));
    }

    #[test]
    fn install_writes_the_server_and_the_agent_and_touches_nothing_else() {
        let bed = Bed::new();
        for target in targets(&bed.home, &bed.env, false) {
            install(&target, &program()).unwrap();
        }
        let text = std::fs::read_to_string(bed.work().join(".claude.json")).unwrap();
        assert!(
            text.contains("// the owner's own file"),
            "comments stay:\n{text}"
        );
        let value = crate::model::jsonc::parse(&text).unwrap();
        assert_eq!(value["numStartups"], 3);
        assert_eq!(value["mcpServers"]["other"]["command"], "x");
        assert_eq!(
            value["mcpServers"]["cdeck"],
            json!({"type":"stdio","command":"/opt/cdeck/cdeck","args":["mcp"],"env":{}})
        );
        let agent =
            std::fs::read_to_string(bed.work().join("agents/antigravity-research.md")).unwrap();
        assert!(agent.starts_with("---\nname: antigravity-research\n"));
        assert!(agent.contains("\ntools: mcp__cdeck__antigravity_task\nmodel: haiku\n---\n"));
        // A login that has no directory yet is not conjured.
        assert!(!bed.dir.path().join("fresh-home").exists());
        // The default login's files are untouched.
        assert_eq!(
            std::fs::read_to_string(bed.dir.path().join(".claude.json")).unwrap(),
            "{\"theirs\": true}\n"
        );
        assert!(!bed.dir.path().join(".claude/agents").exists());
    }

    #[test]
    fn install_twice_changes_nothing_and_a_moved_binary_is_followed() {
        let bed = Bed::new();
        let target = &bed.work_target();
        assert_eq!(
            install(target, &program()).unwrap().server,
            Some(Change::Written)
        );
        let once = std::fs::read_to_string(&target.claude_json).unwrap();
        let again = install(target, &program()).unwrap();
        assert_eq!(
            (again.server, again.agent),
            (Some(Change::Unchanged), Some(Change::Unchanged))
        );
        assert_eq!(std::fs::read_to_string(&target.claude_json).unwrap(), once);
        let moved = install(target, Path::new("/new/cdeck")).unwrap();
        assert_eq!(moved.server, Some(Change::Written));
        assert!(
            std::fs::read_to_string(&target.claude_json)
                .unwrap()
                .contains("/new/cdeck")
        );
    }

    #[test]
    fn remove_takes_off_exactly_what_was_written() {
        let bed = Bed::new();
        let target = &bed.work_target();
        install(target, &program()).unwrap();
        let done = remove(target).unwrap();
        assert_eq!(
            (done.server, done.agent),
            (Some(Change::Removed), Some(Change::Removed))
        );
        assert_eq!(
            std::fs::read_to_string(&target.claude_json).unwrap(),
            THEIRS
        );
        assert!(!target.agents_dir.join(AGENT_FILE).exists());
        let nothing = remove(target).unwrap();
        assert_eq!(
            (nothing.server, nothing.agent),
            (Some(Change::Unchanged), Some(Change::Unchanged))
        );
    }

    #[test]
    fn what_is_not_cdecks_is_left_alone() {
        let bed = Bed::new();
        let target = &bed.work_target();
        let theirs = "{\"mcpServers\":{\"cdeck\":{\"command\":\"mine\",\"args\":[\"serve\"]}}}";
        std::fs::write(&target.claude_json, theirs).unwrap();
        std::fs::create_dir_all(&target.agents_dir).unwrap();
        let agent = target.agents_dir.join(AGENT_FILE);
        std::fs::write(&agent, "my own agent").unwrap();
        let done = install(target, &program()).unwrap();
        assert_eq!(
            (done.server, done.agent),
            (Some(Change::Foreign), Some(Change::Foreign))
        );
        let gone = remove(target).unwrap();
        assert_eq!(
            (gone.server, gone.agent),
            (Some(Change::Foreign), Some(Change::Foreign))
        );
        assert_eq!(
            std::fs::read_to_string(&target.claude_json).unwrap(),
            theirs
        );
        assert_eq!(std::fs::read_to_string(&agent).unwrap(), "my own agent");
    }

    #[test]
    fn a_file_that_is_not_json_is_an_error_not_an_overwrite() {
        let bed = Bed::new();
        let target = &bed.work_target();
        std::fs::write(&target.claude_json, "not json at all").unwrap();
        assert!(install(target, &program()).is_err());
        assert_eq!(
            std::fs::read_to_string(&target.claude_json).unwrap(),
            "not json at all"
        );
    }

    #[test]
    fn the_default_login_is_written_and_removed_with_default() {
        let bed = Bed::new();
        let all = targets(&bed.home, &bed.env, true);
        let default = all.last().unwrap();
        install(default, &program()).unwrap();
        let text = std::fs::read_to_string(&default.claude_json).unwrap();
        assert!(text.contains("\"theirs\": true") && text.contains("\"cdeck\""));
        remove(default).unwrap();
        let back: Value =
            serde_json::from_str(&std::fs::read_to_string(&default.claude_json).unwrap()).unwrap();
        assert_eq!(back, json!({"theirs": true}));
    }
}
