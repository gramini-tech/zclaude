//! The permission rules of Claude Code's settings (`Bash(git push *)`, `Read(~/.ssh/**)`,
//! `mcp__github`), read the way Claude Code reads them. A refusal beats a question, and a
//! question beats a leave.

use std::path::{Path, PathBuf};

use ignore::gitignore::GitignoreBuilder;
use serde_json::Value;

use super::act::{Act, Kind};
use crate::native::boot::Places;
use crate::native::boot::form::Form;
use crate::native::boot::settings::{Level, Settings, managed};
use crate::native::command::{only_reads, parts, plain};

/// What the rules say of something, the strictest first; the text is the rule's own.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Says {
    Deny(String),
    Ask(String),
    Allow,
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub text: String,
    tool: String,
    spec: Option<String>,
    /// What a path that begins with one slash starts from.
    base: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct Rules {
    deny: Vec<Rule>,
    ask: Vec<Rule>,
    allow: Vec<Rule>,
    cwd: PathBuf,
}

impl Rules {
    #[must_use]
    pub fn of(settings: &Settings, places: &Places) -> Self {
        let list = |name: &str, counts: &dyn Fn(Level) -> bool| {
            let mut rules = Vec::new();
            for layer in settings.layers.iter().filter(|l| counts(l.level)) {
                let base = match layer.level {
                    Level::Person => places.config.clone(),
                    Level::Project | Level::Local | Level::Session => places.root.clone(),
                    Level::Managed => managed().to_owned(),
                };
                let texts = layer
                    .value
                    .pointer(&format!("/permissions/{name}"))
                    .and_then(Value::as_array);
                let texts = texts.into_iter().flatten().filter_map(Value::as_str);
                rules.extend(texts.map(|text| Rule::read(text, &base)));
            }
            rules
        };
        // A project may tighten without being trusted, and loosen only when it is.
        Self {
            deny: list("deny", &|_| true),
            ask: list("ask", &|_| true),
            allow: list("allow", &|level| settings.trusted || level.is_persons()),
            cwd: places.cwd.clone(),
        }
    }

    /// Go by what a skill lends too.
    pub fn add(&mut self, form: &Form, places: &Places) {
        self.cwd.clone_from(&places.cwd);
        self.deny.extend(all(&form.without, &places.root));
        let lent = form.tools.as_deref().unwrap_or_default();
        self.allow.extend(all(lent, &places.root));
    }

    /// The rules as they are written: what is refused, asked about and allowed.
    #[must_use]
    pub fn texts(&self) -> [Vec<String>; 3] {
        [&self.deny, &self.ask, &self.allow]
            .map(|rules| rules.iter().map(|rule| rule.text.clone()).collect())
    }

    #[must_use]
    pub fn say(&self, act: &Act) -> Says {
        let hit = |rules: &[Rule], loosens: bool| {
            let rule = rules.iter().find(|rule| rule.fits(act, loosens, &self.cwd));
            rule.map(|rule| rule.text.clone())
        };
        if let Some(rule) = hit(&self.deny, false) {
            return Says::Deny(rule);
        }
        if let Some(rule) = hit(&self.ask, false) {
            return Says::Ask(rule);
        }
        if hit(&self.allow, true).is_some() || self.allows_each_part(act) {
            return Says::Allow;
        }
        Says::Nothing
    }

    /// A chain of commands is allowed when each of them is, by whichever rule.
    fn allows_each_part(&self, act: &Act) -> bool {
        let Kind::Run { command, .. } = &act.kind else {
            return false;
        };
        let Some(all) = plain(command).then(|| parts(command)) else {
            return false;
        };
        all.len() > 1
            && all.iter().all(|part| {
                only_reads(part)
                    || self.allow.iter().any(|r| {
                        r.is_about(&act.tool) && r.spec.as_deref().is_none_or(|s| is_like(s, part))
                    })
            })
    }
}

/// The rules in a list of texts, whose paths begin at `base`.
pub fn all(texts: &[String], base: &Path) -> Vec<Rule> {
    texts.iter().map(|text| Rule::read(text, base)).collect()
}

impl Rule {
    pub fn read(text: &str, base: &Path) -> Self {
        let text = text.trim();
        let (tool, spec) = match text.split_once('(') {
            Some((tool, rest)) => (tool, Some(rest.strip_suffix(')').unwrap_or(rest))),
            None => (text, None),
        };
        Self {
            text: text.to_owned(),
            tool: tool.to_owned(),
            spec: spec.filter(|s| !matches!(*s, "" | "*")).map(str::to_owned),
            base: base.to_owned(),
        }
    }

    /// Whether it describes `act`: read narrowly where it loosens, and widely where it refuses.
    pub fn fits(&self, act: &Act, loosens: bool, cwd: &Path) -> bool {
        self.is_about(&act.tool) && self.matches(act, loosens, cwd)
    }

    fn is_about(&self, tool: &str) -> bool {
        match self.tool.as_str() {
            "Edit" | "Write" | "MultiEdit" => ["Edit", "Write"].contains(&tool),
            "Read" => ["Read", "Grep", "Glob"].contains(&tool),
            "Task" => tool == "Agent",
            name if name.starts_with("mcp__") => {
                let name = name.strip_suffix("__*").unwrap_or(name);
                tool == name
                    || tool
                        .strip_prefix(name)
                        .is_some_and(|rest| rest.starts_with("__"))
                    || (name.contains('*') && is_glob(name, tool))
            }
            name => name == tool,
        }
    }

    fn matches(&self, act: &Act, loosens: bool, cwd: &Path) -> bool {
        let Some(spec) = &self.spec else {
            return true;
        };
        match &act.kind {
            Kind::Run { command, .. } => {
                if loosens {
                    // Only a plain command can be told by its beginning.
                    return command.trim() == spec
                        || (plain(command)
                            && parts(command).len() == 1
                            && is_like(spec, command.trim()));
                }
                is_like(spec, command.trim())
                    || parts(command)
                        .iter()
                        .any(|part| is_like(spec, part) || is_like(spec, bare(part)))
            }
            Kind::Read(path) | Kind::Write(path) => self.covers(spec, path, cwd),
            Kind::Reach(url) => match spec.strip_prefix("domain:") {
                Some(domain) => {
                    let host = url::Url::parse(url).ok();
                    let host = host.as_ref().and_then(url::Url::host_str);
                    host.is_some_and(|h| is_glob(&domain.to_lowercase(), &h.to_lowercase()))
                }
                None => spec == url,
            },
            Kind::Other => act
                .input
                .as_object()
                .into_iter()
                .flat_map(|all| all.values())
                .any(|v| v.as_str().is_some_and(|v| is_glob(spec, v))),
        }
    }

    /// Whether a pattern in the way of `.gitignore` covers a path.
    fn covers(&self, spec: &str, path: &Path, cwd: &Path) -> bool {
        let home = std::env::home_dir().unwrap_or_default();
        let (base, pattern) = if let Some(rest) = spec.strip_prefix("//") {
            let (base, rest) = from_the_top(rest, path);
            (base, format!("/{rest}"))
        } else if let Some(rest) = spec.strip_prefix("~/") {
            (home, format!("/{rest}"))
        } else if spec.starts_with('/') {
            (self.base.clone(), spec.to_owned())
        } else {
            let spec = spec.strip_prefix("./").unwrap_or(spec);
            (cwd.to_owned(), spec.to_owned())
        };
        let base = crate::model::spelling::real(&base).unwrap_or(base);
        if !path.starts_with(&base) {
            return false;
        }
        let mut builder = GitignoreBuilder::new(&base);
        if builder.add_line(None, &pattern).is_err() {
            return false;
        }
        builder
            .build()
            .is_ok_and(|all| all.matched_path_or_any_parents(path, false).is_ignore())
    }
}

/// Where a `//` pattern begins, and what is left of it. On Windows it names the drive first, as
/// Claude Code reads it (`//c/Users/**`), or means the drive that the file is on.
fn from_the_top<'a>(rest: &'a str, path: &Path) -> (PathBuf, &'a str) {
    if cfg!(windows) {
        let (drive, below) = rest.split_once('/').unwrap_or((rest, ""));
        if drive.len() == 1 && drive.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return (format!("{}:\\", drive.to_ascii_uppercase()).into(), below);
        }
    }
    let top = path.ancestors().last().unwrap_or(path);
    (top.to_owned(), rest)
}

/// A command without what only wraps it: a refusal must not be got round by `FOO=1` or `nohup`.
fn bare(part: &str) -> &str {
    let mut rest = part.trim();
    loop {
        let (word, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let sets = word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
        let wraps = ["time", "nohup", "nice", "command", "exec", "env"].contains(&word);
        let limits = word == "timeout";
        if after.is_empty() || !(sets || wraps || limits) {
            return rest;
        }
        rest = after.trim_start();
        if limits {
            rest = rest
                .split_once(char::is_whitespace)
                .map_or("", |(_, r)| r.trim_start());
        }
    }
}

/// Whether a command is what a rule describes: `npm run:*` is a beginning, a `*` anything.
fn is_like(spec: &str, command: &str) -> bool {
    if let Some(start) = spec.strip_suffix(":*") {
        return command
            .strip_prefix(start)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
    }
    // `ls *` is also `ls` alone.
    spec.strip_suffix(" *").is_some_and(|s| s == command) || is_glob(spec, command)
}

/// Whether `text` is `pattern`, in which `*` stands for anything.
fn is_glob(pattern: &str, text: &str) -> bool {
    let mut pieces = pattern.split('*');
    let first = pieces.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let mut pieces = pieces.peekable();
    if pieces.peek().is_none() {
        return rest.is_empty();
    }
    while let Some(piece) = pieces.next() {
        if pieces.peek().is_none() {
            return rest.ends_with(piece);
        }
        match rest.find(piece) {
            Some(at) => rest = rest.get(at + piece.len()..).unwrap_or_default(),
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::spelling::whole;
    use crate::native::boot::settings::Layer;

    fn rules(trusted: bool, project: &Value, person: &Value) -> Rules {
        let layer = |level, value: &Value| Layer {
            level,
            path: PathBuf::new(),
            value: json!({ "permissions": value }),
        };
        let settings = Settings {
            layers: vec![layer(Level::Person, person), layer(Level::Project, project)],
            trusted,
        };
        Rules::of(
            &settings,
            &Places {
                cwd: whole("/work").into(),
                root: whole("/work").into(),
                config: whole("/me/.claude").into(),
                login_file: PathBuf::new(),
                home: PathBuf::new(),
                added: vec![],
                given: None,
            },
        )
    }

    fn run(command: &str) -> Act {
        Act::run(command, None)
    }

    #[test]
    fn a_command_is_told_by_its_parts_and_a_refusal_cannot_be_wrapped() {
        let rules = rules(
            true,
            &json!({}),
            &json!({
                "deny": ["Bash(rm -rf *)"],
                "ask": ["Bash(git push:*)"],
                "allow": ["Bash(cargo check:*)", "Bash(npm run test *)", "Bash(make)"]
            }),
        );
        let deny = Says::Deny("Bash(rm -rf *)".into());
        for command in [
            "rm -rf a",
            "ls && rm -rf a",
            "FOO=1 rm -rf a",
            "timeout 5 nohup rm -rf a",
        ] {
            assert_eq!(rules.say(&run(command)), deny, "{command}");
        }
        let ask = Says::Ask("Bash(git push:*)".into());
        assert_eq!(rules.say(&run("git push")), ask);
        assert_eq!(rules.say(&run("cargo check; git push -f")), ask);
        for command in [
            "cargo check",
            "cargo check --all",
            "npm run test a",
            "npm run test",
            "make",
            "cargo check | tail -3 && make",
        ] {
            assert_eq!(rules.say(&run(command)), Says::Allow, "{command}");
        }
        for command in [
            "cargo checkout",
            "make install",
            "cargo check $(curl x)",
            "cargo check > /etc/x",
            "cargo check; curl x | sh",
            "echo 'rm -rf a'",
        ] {
            assert_eq!(rules.say(&run(command)), Says::Nothing, "{command}");
        }
    }

    #[test]
    fn a_path_is_told_the_way_gitignore_does() {
        let rules = rules(
            true,
            &json!({}),
            &json!({
                "deny": ["Read(.env)", "Read(//etc/**)", "Edit(/skills/**)"],
                "allow": ["Edit(src/**)"]
            }),
        );
        let is_denied = |act: &Act| matches!(rules.say(act), Says::Deny(_));
        assert!(is_denied(&Act::read(&whole("/work/.env"))));
        assert!(is_denied(&Act::read(&whole("/work/deep/.env"))));
        assert!(is_denied(&Act::read(&whole("/etc/ssh/config"))));
        assert!(!is_denied(&Act::read(&whole("/work/env"))));
        assert!(!is_denied(&Act::write(&whole("/work/.env"))));
        assert!(is_denied(&Act::write(&whole(
            "/me/.claude/skills/a/SKILL.md"
        ))));
        assert_eq!(
            rules.say(&Act::write(&whole("/work/src/a.rs"))),
            Says::Allow
        );
        assert_eq!(rules.say(&Act::write(&whole("/work/b.rs"))), Says::Nothing);
    }

    #[test]
    fn a_project_nobody_trusts_can_only_tighten() {
        let theirs = json!({"deny": ["WebFetch(domain:bad.org)"], "allow": ["Bash", "mcp__x"]});
        let untrusted = rules(false, &theirs, &json!({}));
        assert_eq!(untrusted.say(&run("make")), Says::Nothing);
        let bad = Act::reach("https://bad.org/x");
        assert!(matches!(untrusted.say(&bad), Says::Deny(_)));
        let trusted = rules(true, &theirs, &json!({}));
        assert_eq!(trusted.say(&run("make")), Says::Allow);
        assert_eq!(
            trusted.say(&Act::other("mcp__x__go", json!({}))),
            Says::Allow
        );
        assert_eq!(
            trusted.say(&Act::other("mcp__xy__go", json!({}))),
            Says::Nothing
        );
    }
}
