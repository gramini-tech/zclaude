//! The person's hooks, as Claude Code runs them: the same settings, the same JSON in and out, the
//! same names of tools. A guard that fails refuses: what it would have said is not known.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use regex::Regex;
use serde_json::{Value, json};

use super::act::Act;
use super::rules::Rule;
use crate::model::{hook_files, proc};
use crate::native::boot::Places;
use crate::native::boot::settings::{Settings, json_file};
use crate::native::boot::skills::Plugin;
use crate::native::shell_env;
use crate::native::tools::shell::ShellEnv;

pub mod listed;

const LIMIT: Duration = Duration::from_secs(60);
/// The session is over: nobody waits longer for its hooks.
const LIMIT_AT_END: Duration = Duration::from_secs(5);

/// The moments that a hook can be for, by Claude Code's names.
pub const START: &str = "SessionStart";
pub const END: &str = "SessionEnd";
pub const PROMPT: &str = "UserPromptSubmit";
pub const BEFORE: &str = "PreToolUse";
pub const AFTER: &str = "PostToolUse";
pub const AFTER_FAILURE: &str = "PostToolUseFailure";
pub const PERMISSION: &str = "PermissionRequest";
pub const NOTICE: &str = "Notification";
pub const STOP: &str = "Stop";
pub const STOP_FAILURE: &str = "StopFailure";
pub const COMPACT: &str = "PreCompact";
const CHILD_START: &str = "SubagentStart";
const CHILD_STOP: &str = "SubagentStop";

/// Which session it is, as hooks are told: they know a child as an agent of the session that
/// started it.
#[derive(Debug, Clone, Default)]
pub struct Who {
    pub id: String,
    pub parent: Option<Parent>,
}

#[derive(Debug, Clone)]
pub struct Parent {
    pub id: String,
    /// The role that the child has there.
    pub role: String,
}

impl From<&str> for Who {
    fn from(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            parent: None,
        }
    }
}

impl Who {
    /// A moment of this session as hooks know it, with what their matchers are about. A child has
    /// no prompts of the person's, and its end is that of its work.
    fn moment<'a>(&'a self, event: &'a str, subject: &'a str) -> Option<(&'a str, &'a str)> {
        let Some(parent) = &self.parent else {
            return Some((event, subject));
        };
        match event {
            START if subject == "compact" => None,
            START => Some((CHILD_START, &parent.role)),
            STOP | STOP_FAILURE => Some((CHILD_STOP, &parent.role)),
            PROMPT | END => None,
            _ => Some((event, subject)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

/// What the hooks of one moment say together: the strictest decision, and everything else.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Heard {
    pub decision: Option<Decision>,
    /// Of that decision.
    pub reason: String,
    /// The input a hook wants instead.
    pub updated: Option<Value>,
    /// For the model.
    pub context: Vec<String>,
    /// For the person.
    pub notes: Vec<String>,
    /// The turn is to end, for this reason.
    pub halt: Option<String>,
}

impl Heard {
    fn decide(&mut self, decision: Decision, reason: &str) {
        if self.decision.is_none_or(|d| d < decision) {
            self.decision = Some(decision);
            reason.trim().clone_into(&mut self.reason);
        }
    }

    fn join(&mut self, other: Self) {
        if let Some(decision) = other.decision {
            self.decide(decision, &other.reason);
        }
        self.updated = other.updated.or(self.updated.take());
        self.context.extend(other.context);
        self.notes.extend(other.notes);
        self.halt = self.halt.take().or(other.halt);
    }

    #[must_use]
    pub fn denies(&self) -> bool {
        self.decision == Some(Decision::Deny)
    }
}

#[derive(Debug, Clone)]
enum Matcher {
    Any,
    Names(Vec<String>),
    Like(Regex),
}

impl Matcher {
    fn of(text: &str) -> Self {
        let is_name = |c: char| c.is_alphanumeric() || "_|".contains(c);
        if matches!(text, "" | "*") {
            Self::Any
        } else if text.chars().all(is_name) {
            Self::Names(text.split('|').map(str::to_owned).collect())
        } else {
            Regex::new(text).map_or_else(|_| Self::Names(vec![text.to_owned()]), Self::Like)
        }
    }

    fn fits(&self, subject: &str) -> bool {
        match self {
            Self::Any => true,
            // `Task` is the older name of `Agent`.
            Self::Names(names) => names
                .iter()
                .any(|n| n == subject || (n == "Task" && subject == "Agent")),
            Self::Like(like) => like.is_match(subject),
        }
    }
}

#[derive(Debug, Clone)]
struct Hook {
    event: String,
    matcher: Matcher,
    /// Only for calls that this permission rule describes.
    only: Option<Rule>,
    command: String,
    /// With them, the command is a program and no shell reads it.
    args: Option<Vec<String>>,
    limit: Duration,
    is_async: bool,
    by: By,
}

impl Hook {
    /// One hook of a settings file, or why it is not run here.
    fn read(
        event: &str,
        matcher: &str,
        hook: &Value,
        (by, root): (&By, &Path),
    ) -> Result<Self, String> {
        let text = |key: &str| hook.get(key).and_then(Value::as_str);
        let kind = text("type").unwrap_or("command");
        let command = text("command").filter(|_| kind == "command");
        let command = command.ok_or_else(|| {
            format!("A hook on {event} is of the type {kind:?}, which is not run here.")
        })?;
        let command = by.placed(command, root);
        let args = hook.get("args").and_then(Value::as_array);
        if let Some(program) = hook_files::missing(&command, args.is_some()) {
            return Err(format!(
                "A hook is left out: {} is not there.",
                program.display()
            ));
        }
        let args = args.map(|all| {
            let all = all.iter().filter_map(Value::as_str);
            all.map(|one| by.placed(one, root)).collect()
        });
        Ok(Self {
            event: event.to_owned(),
            matcher: Matcher::of(matcher),
            only: text("if").map(|rule| Rule::read(rule, root)),
            command,
            args,
            limit: limit_of(hook),
            is_async: hook.get("async").and_then(Value::as_bool) == Some(true),
            by: by.clone(),
        })
    }

    fn is(&self, other: &Self) -> bool {
        (&self.event, &self.command, &self.args) == (&other.event, &other.command, &other.args)
            && format!("{:?}", self.matcher) == format!("{:?}", other.matcher)
    }
}

fn limit_of(hook: &Value) -> Duration {
    let seconds = hook.get("timeout").and_then(Value::as_f64);
    let set = seconds.and_then(|s| Duration::try_from_secs_f64(s).ok());
    set.unwrap_or(LIMIT)
}

/// Whose a hook is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum By {
    Settings,
    Plugin(PathBuf),
}

impl By {
    /// A text of the hook with the folders in it that it names.
    fn placed(&self, text: &str, root: &Path) -> String {
        let text = text.replace("${CLAUDE_PROJECT_DIR}", &root.to_string_lossy());
        match self {
            Self::Plugin(at) => text.replace("${CLAUDE_PLUGIN_ROOT}", &at.to_string_lossy()),
            Self::Settings => text,
        }
    }
}

/// All hooks of a session, and what each is told of it.
#[derive(Debug, Default)]
pub struct Hooks {
    all: Vec<Hook>,
    /// What cannot be run here, a line each.
    pub notes: Vec<String>,
    /// The person has them all off.
    is_off: bool,
    who: Who,
    log: PathBuf,
    cwd: PathBuf,
    root: PathBuf,
    config: PathBuf,
    env: Arc<ShellEnv>,
}

impl Hooks {
    #[must_use]
    pub fn read(
        settings: &Settings,
        plugins: &[Plugin],
        at: &Places,
        who: &Who,
        log: PathBuf,
        env: Arc<ShellEnv>,
    ) -> Self {
        let mut hooks = Self {
            who: who.clone(),
            log,
            cwd: at.cwd.clone(),
            root: at.root.clone(),
            config: at.config.clone(),
            env,
            ..Self::default()
        };
        hooks.is_off = settings.is_on("/disableAllHooks");
        let mut files: Vec<(&Value, By)> = settings
            .counted()
            .map(|layer| (&layer.value, By::Settings))
            .collect();
        let mut plugged = Vec::new();
        for plugin in plugins {
            for file in ["hooks/hooks.json", ".claude-plugin/plugin.json"] {
                match json_file(&plugin.at.join(file)) {
                    Ok(Some(value)) => plugged.push((value, By::Plugin(plugin.at.clone()))),
                    Ok(None) => {}
                    Err(fault) => hooks.notes.push(fault.what),
                }
            }
        }
        files.extend(plugged.iter().map(|(value, by)| (value, by.clone())));
        for (file, by) in files {
            hooks.add(file, &by);
        }
        hooks
    }

    /// Whether the person runs a guard of this name by themself at this moment: then cdeck does not
    /// say the same again.
    #[must_use]
    pub fn run_a(&self, script: &str, event: &str) -> bool {
        let names = |text: &String| text.contains(script);
        let mut all = self.all.iter().filter(|h| h.event == event);
        all.any(|h| names(&h.command) || h.args.iter().flatten().any(names))
    }

    pub(super) fn add(&mut self, file: &Value, by: &By) {
        if self.is_off {
            return;
        }
        let events = file.get("hooks").and_then(Value::as_object);
        for (event, groups) in events.into_iter().flatten() {
            for group in groups.as_array().into_iter().flatten() {
                let matcher = group.get("matcher").and_then(Value::as_str);
                for hook in group
                    .get("hooks")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    self.add_one(event, matcher.unwrap_or_default(), hook, by);
                }
            }
        }
    }

    fn add_one(&mut self, event: &str, matcher: &str, hook: &Value, by: &By) {
        match Hook::read(event, matcher, hook, (by, &self.root)) {
            Err(note) if self.notes.contains(&note) => {}
            Err(note) => self.notes.push(note),
            // The same one from two places runs once.
            Ok(new) if self.all.iter().any(|known| known.is(&new)) => {}
            Ok(new) => self.all.push(new),
        }
    }

    fn for_moment(&self, event: &str, subject: &str, act: Option<&Act>) -> Vec<&Hook> {
        self.all
            .iter()
            .filter(|h| h.event == event && h.matcher.fits(subject))
            .filter(|h| match (&h.only, act) {
                (Some(rule), Some(act)) => rule.fits(act, false, &self.cwd),
                _ => true,
            })
            .collect()
    }

    /// Whether anybody listens, so that nothing is put together for nobody.
    #[must_use]
    pub fn listen(&self, event: &str) -> bool {
        let known = self.who.moment(event, "");
        known.is_some_and(|(event, _)| self.all.iter().any(|h| h.event == event))
    }

    /// Run the hooks for a moment, all at once, and hear what they say. `subject` is what their
    /// matchers are about: a tool's name, or why a session started.
    pub async fn fire(
        &self,
        event: &str,
        subject: &str,
        act: Option<&Act>,
        mode: &str,
        about: &Value,
    ) -> Heard {
        let mut heard = Heard::default();
        let Some((event, subject)) = self.who.moment(event, subject) else {
            return heard;
        };
        let hooks = self.for_moment(event, subject, act);
        if hooks.is_empty() {
            return heard;
        }
        let mut input = json!({
            "session_id": self.who.parent.as_ref().map_or(&self.who.id, |parent| &parent.id),
            "transcript_path": self.log,
            "cwd": self.cwd,
            "permission_mode": mode,
            "hook_event_name": event,
        });
        if let (Some(all), Some(about)) = (input.as_object_mut(), about.as_object()) {
            all.extend(about.clone());
            if let Some(parent) = &self.who.parent {
                all.insert("agent_id".to_owned(), json!(self.who.id));
                all.insert("agent_type".to_owned(), json!(parent.role));
            }
        }
        let input = input.to_string();
        let mut running = Vec::with_capacity(hooks.len());
        for hook in hooks {
            running.push(self.run(hook, &input));
        }
        for one in join_all(running).await {
            heard.join(one);
        }
        for note in &heard.notes {
            tracing::warn!(event, note, "a hook says");
        }
        heard
    }

    async fn run(&self, hook: &Hook, input: &str) -> Heard {
        let mut command = if let Some(args) = &hook.args {
            let mut command = Command::new(&hook.command);
            command.args(args);
            command
        } else {
            let shell = if cfg!(windows) {
                shell_env::bash()
            } else {
                "sh".as_ref()
            };
            shell_env::command(shell, &["-c".into(), hook.command.clone().into()])
        };
        if let Some(env) = shell_env::wait(&self.env).await {
            command.env_clear().envs(env.iter().cloned());
        }
        command
            .current_dir(&self.cwd)
            .env("CLAUDE_PROJECT_DIR", &self.root)
            .env("CLAUDE_CONFIG_DIR", &self.config);
        if let By::Plugin(plugin) = &hook.by {
            command.env("CLAUDE_PLUGIN_ROOT", plugin);
        }
        crate::native::keep::group::own(&mut command);
        let limit = if hook.event == END {
            hook.limit.min(LIMIT_AT_END)
        } else {
            hook.limit
        };
        let running = proc::awaited(command, Some(input.to_owned()), limit);
        if hook.is_async {
            tokio::spawn(running);
            return Heard::default();
        }
        let ran = running.await;
        let failed = match &ran {
            Err(error) => error.to_string(),
            Ok(ran) if ran.timed_out => format!("it took longer than {} s", limit.as_secs()),
            Ok(ran) if ran.code == Some(0) => return said(&hook.event, &ran.stdout),
            Ok(ran) if ran.code == Some(2) => {
                let mut heard = Heard::default();
                let reason = if ran.stderr.trim().is_empty() {
                    "a hook refused it, without a reason"
                } else {
                    &ran.stderr
                };
                heard.decide(Decision::Deny, reason);
                return heard;
            }
            Ok(ran) => {
                let last = ran.text();
                let last = last.lines().last().unwrap_or_default().to_owned();
                match ran.code {
                    Some(code) => format!("exit code {code}: {last}"),
                    None => format!("it was ended: {last}"),
                }
            }
        };
        let name: String = hook.command.chars().take(120).collect();
        let note = format!("The hook `{name}` on {} failed: {failed}", hook.event);
        let mut heard = Heard::default();
        if hook.event == BEFORE {
            let reason = format!("{note}. What it guards is not known, so nothing was done.");
            heard.decide(Decision::Deny, &reason);
        }
        heard.notes.push(note);
        heard
    }
}

/// What a hook that ended well printed.
fn said(event: &str, stdout: &str) -> Heard {
    let mut heard = Heard::default();
    let text = stdout.trim();
    let Some(value) = serde_json::from_str::<Value>(text)
        .ok()
        .filter(Value::is_object)
    else {
        // Only here plain words are for the model.
        if [START, PROMPT].contains(&event) && !text.is_empty() {
            heard.context.push(text.to_owned());
        }
        return heard;
    };
    let word = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);
    let reason = word("/reason").unwrap_or_default();
    match word("/decision") {
        Some("block") => heard.decide(Decision::Deny, reason),
        Some("approve") => heard.decide(Decision::Allow, reason),
        _ => {}
    }
    let reason = word("/hookSpecificOutput/permissionDecisionReason").unwrap_or_default();
    match word("/hookSpecificOutput/permissionDecision") {
        Some("deny") => heard.decide(Decision::Deny, reason),
        Some("ask") => heard.decide(Decision::Ask, reason),
        Some("allow") => heard.decide(Decision::Allow, reason),
        _ => {}
    }
    let updated = value.pointer("/hookSpecificOutput/updatedInput");
    heard.updated = updated.filter(|v| v.is_object()).cloned();
    match word("/hookSpecificOutput/decision/behavior") {
        Some("deny") => {
            let why = word("/hookSpecificOutput/decision/message").unwrap_or_default();
            heard.decide(Decision::Deny, why);
        }
        // One that allows something else than what is asked for allows nothing.
        Some("allow")
            if value
                .pointer("/hookSpecificOutput/decision/updatedInput")
                .is_none() =>
        {
            heard.decide(Decision::Allow, "");
        }
        _ => {}
    }
    let context = word("/hookSpecificOutput/additionalContext").map(str::trim);
    heard
        .context
        .extend(context.filter(|c| !c.is_empty()).map(str::to_owned));
    heard
        .notes
        .extend(word("/systemMessage").map(str::to_owned));
    if value.get("continue").and_then(Value::as_bool) == Some(false) {
        let why = word("/stopReason").unwrap_or("it gave no reason");
        heard.halt = Some(why.to_owned());
    }
    heard
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::boot::testkit::{Scratch, scratch};
    use crate::native::tools::testkit::held;

    fn hooks(at: &Scratch, hooks: &Value) -> Hooks {
        at.config("settings.json", &json!({ "hooks": hooks }).to_string());
        let settings = Settings::read(&at.places).unwrap();
        let env: Arc<ShellEnv> = Arc::default();
        env.set(std::env::vars_os().collect()).unwrap();
        Hooks::read(&settings, &[], &at.places, &"s".into(), "/log".into(), env)
    }

    fn before(hooks: &Hooks, act: &Act) -> Heard {
        let more = json!({ "tool_name": act.tool, "tool_input": act.input });
        held(hooks.fire(BEFORE, &act.tool, Some(act), "auto", &more))
    }

    fn one(matcher: &str, command: &str) -> Value {
        json!({ "matcher": matcher, "hooks": [{ "type": "command", "command": command }] })
    }

    #[test]
    fn a_hook_reads_what_claude_code_would_send_and_the_strictest_wins() {
        let at = scratch("");
        let ask = r#"echo '{"hookSpecificOutput":{"permissionDecision":"ask","permissionDecisionReason":"sure?","additionalContext":"mind the gap"}}'"#;
        let deny = r#"grep -q '"command":"rm a"' && { echo "not that" >&2; exit 2; }; exit 0"#;
        let hooks = hooks(
            &at,
            &json!({ "PreToolUse": [one("Bash", ask), one("Ba.*", deny), one("Bash", ask)] }),
        );
        assert_eq!(hooks.all.len(), 2);
        let heard = before(&hooks, &Act::run("rm a", None));
        assert_eq!(
            (heard.decision, &*heard.reason),
            (Some(Decision::Deny), "not that")
        );
        let heard = before(&hooks, &Act::run("ls", None));
        assert_eq!(
            (heard.decision, &*heard.reason),
            (Some(Decision::Ask), "sure?")
        );
        assert_eq!(heard.context, ["mind the gap"]);
        assert_eq!(before(&hooks, &Act::read("/a")), Heard::default());
    }

    #[test]
    fn a_hook_that_was_never_there_is_told_and_one_that_goes_away_refuses() {
        let at = scratch("");
        let guard = at.places.root.join("guard.sh");
        std::fs::write(&guard, "exit 0").unwrap();
        let guard = guard.to_str().unwrap();
        let hooks = hooks(
            &at,
            &json!({ "PreToolUse": [one("Bash", "/nowhere/status -q"), one("Read", guard), one("Grep", "/nowhere/status -q")] }),
        );
        assert_eq!(before(&hooks, &Act::run("ls", None)), Heard::default());
        assert_eq!(
            hooks.notes,
            ["A hook is left out: /nowhere/status is not there."]
        );
        std::fs::remove_file(guard).unwrap();
        assert!(before(&hooks, &Act::read("/a")).denies());
    }

    #[test]
    fn a_guard_that_fails_or_hangs_refuses_and_another_hook_does_not() {
        let at = scratch("");
        let hanging =
            json!({ "hooks": [{ "type": "command", "command": "sleep 5", "timeout": 0.2 }] });
        let hooks = hooks(
            &at,
            &json!({
                "PreToolUse": [one("Bash", "exit 7"), { "matcher": "Read", "hooks": hanging["hooks"] },
                    { "matcher": "Grep", "hooks": [{ "type": "command", "command": "no-such-program", "args": [] }] }],
                "PostToolUse": [one("", "exit 7")],
                "Stop": [{ "hooks": [{ "type": "prompt", "prompt": "?" }] }]
            }),
        );
        let began = std::time::Instant::now();
        for act in [Act::run("ls", None), Act::read("/a")] {
            let heard = before(&hooks, &act);
            assert!(
                heard.denies() && heard.reason.contains("What it guards"),
                "{heard:?}"
            );
        }
        assert!(began.elapsed() < Duration::from_secs(3));
        let grep = Act::other("Grep", json!({}));
        assert!(before(&hooks, &grep).denies());
        let after = held(hooks.fire(AFTER, "Bash", None, "auto", &json!({})));
        assert_eq!((after.decision, after.notes.len()), (None, 1));
        assert_eq!(hooks.notes.len(), 1);
    }

    #[test]
    fn a_rule_limits_a_hook_and_words_are_for_the_model_only_at_the_start() {
        let at = scratch("");
        let mut pushes = one("Bash", "exit 2");
        pushes["hooks"][0]["if"] = json!("Bash(git push *)");
        let hooks = hooks(
            &at,
            &json!({ "PreToolUse": [pushes], "SessionStart": [one("startup", "echo hello; pwd; echo $CLAUDE_PROJECT_DIR")],
                "Stop": [one("", "echo hello")] }),
        );
        assert!(before(&hooks, &Act::run("git push -f", None)).denies());
        assert!(!before(&hooks, &Act::run("git status", None)).denies());
        let root = at.places.root.display();
        let start = held(hooks.fire(START, "startup", None, "auto", &json!({})));
        assert_eq!(start.context, [format!("hello\n{root}\n{root}")]);
        let none = held(hooks.fire(START, "resume", None, "auto", &json!({})));
        assert_eq!(none.context, Vec::<String>::new());
        assert_eq!(
            held(hooks.fire(STOP, "", None, "auto", &json!({}))),
            Heard::default()
        );
    }
}
