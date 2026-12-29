//! The person's hooks, as Claude Code runs them: the same settings, the same JSON in and out, the
//! same names of tools. A guard that fails refuses: what it would have said is not known.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::join_all;
use serde_json::{Value, json};

use super::act::Act;
use crate::native::boot::Places;
use crate::native::boot::settings::{Settings, json_file};
use crate::native::boot::skills::Plugin;
use crate::native::tools::Cx;
use crate::native::tools::shell::ShellEnv;

mod asked;
mod heard;
mod hook;
pub mod listed;
mod moment;
mod run;
mod variables;
mod way;
mod web;

pub use heard::{Decision, Heard};
pub(super) use hook::By;
use hook::{Hook, Matcher};
pub use moment::*;
use run::Run;
pub use web::LONGEST;

/// Where a session's hooks run, and what all of them are told and allowed.
#[derive(Debug, Default)]
struct Place {
    who: Who,
    log: PathBuf,
    cwd: PathBuf,
    root: PathBuf,
    config: PathBuf,
    env: Arc<ShellEnv>,
    bounds: web::Bounds,
    /// The hooks that run once and have.
    done: Done,
}

/// What stays when the settings are read again: which hooks have done their one run.
pub type Done = Arc<Mutex<BTreeSet<String>>>;

impl Place {
    fn new(
        settings: &Settings,
        at: &Places,
        who: &Who,
        log: PathBuf,
        (env, done): (Arc<ShellEnv>, Done),
    ) -> Self {
        let list = |name: &str| {
            let is_there = settings.get(name).is_some();
            is_there.then(|| settings.names(name))
        };
        Self {
            who: who.clone(),
            log,
            cwd: at.cwd.clone(),
            root: at.root.clone(),
            config: at.config.clone(),
            env,
            bounds: web::Bounds {
                urls: list("/allowedHttpHookUrls"),
                vars: list("/httpHookAllowedEnvVars"),
            },
            done,
        }
    }

    /// The file in which a hook on `event` may leave variables for the commands that follow.
    fn sets_variables(&self, event: &str) -> Option<PathBuf> {
        [START, FILE]
            .contains(&event)
            .then(|| run::env_file(&self.log))
    }

    /// Whether a hook is to run now: one that runs once does so the first time only.
    fn may_run(&self, hook: &Hook) -> bool {
        let mut done = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        !hook.is_once || done.insert(hook.key())
    }

    /// What hooks are told of a moment.
    fn told(&self, event: &str, about: &Value, cx: &Cx) -> Value {
        let laws = cx.gate.laws();
        let mut input = json!({
            "session_id": self.who.session(),
            "transcript_path": self.log,
            "cwd": self.cwd,
            "permission_mode": cx.gate.mode().theirs(),
            "hook_event_name": event,
        });
        let all = input.as_object_mut();
        if let (Some(all), Some(about)) = (all, about.as_object()) {
            let effort = laws
                .effort
                .map(|effort| json!({ "level": effort.to_string() }));
            all.extend(effort.map(|effort| ("effort".to_owned(), effort)));
            all.extend(about.clone());
            if let Some(parent) = &self.who.parent {
                all.insert("agent_id".to_owned(), json!(self.who.id));
                all.insert("agent_type".to_owned(), json!(parent.role));
            }
        }
        input
    }
}

/// All hooks of a session, and what each is told of it.
#[derive(Debug, Default)]
pub struct Hooks {
    all: Vec<Arc<Hook>>,
    /// What cannot be run here, a line each.
    pub notes: Vec<String>,
    /// The person has them all off.
    is_off: bool,
    place: Arc<Place>,
}

impl Hooks {
    #[must_use]
    pub fn read(
        settings: &Settings,
        plugins: &[Plugin],
        at: &Places,
        (who, log): (&Who, PathBuf),
        kept: (Arc<ShellEnv>, Done),
    ) -> Self {
        let mut hooks = Self {
            is_off: settings.is_on("/disableAllHooks"),
            place: Arc::new(Place::new(settings, at, who, log, kept)),
            ..Self::default()
        };
        for layer in settings.counted() {
            hooks.add(&layer.value, &By::Settings);
        }
        for plugin in plugins {
            hooks.add_plugin(plugin);
        }
        hooks
    }

    fn add_plugin(&mut self, plugin: &Plugin) {
        let by = By::Plugin {
            at: plugin.at.clone(),
            data: plugin.data.clone(),
        };
        for file in ["hooks/hooks.json", ".claude-plugin/plugin.json"] {
            match json_file(&plugin.at.join(file)) {
                Ok(file) => self.add(&file.unwrap_or_default(), &by),
                Err(fault) => self.notes.push(fault.what),
            }
        }
    }

    /// Whether the person runs a guard of this name by themself at this moment: then cdeck does not
    /// say the same again.
    #[must_use]
    pub fn run_a(&self, script: &str, event: &str) -> bool {
        let mut all = self.all.iter().filter(|h| h.event == event);
        all.any(|h| h.way.words().contains(script))
    }

    pub(super) fn add(&mut self, file: &Value, by: &By) {
        if self.is_off {
            return;
        }
        let events = file.get("hooks").and_then(Value::as_object);
        for (event, groups) in events.into_iter().flatten() {
            for group in groups.as_array().into_iter().flatten() {
                let matcher = group.get("matcher").and_then(Value::as_str);
                let hooks = group.get("hooks").and_then(Value::as_array);
                for hook in hooks.into_iter().flatten() {
                    self.add_one(event, matcher.unwrap_or_default(), hook, by);
                }
            }
        }
    }

    fn add_one(&mut self, event: &str, matcher: &str, hook: &Value, by: &By) {
        match Hook::read(event, matcher, hook, (by, &self.place.root)) {
            Err(note) if self.notes.contains(&note) => {}
            Err(note) => self.notes.push(note),
            // The same one from two places runs once.
            Ok(new) if self.all.iter().any(|known| known.key() == new.key()) => {}
            Ok(new) => self.all.push(Arc::new(new)),
        }
    }
}

impl Hooks {
    fn for_moment(&self, event: &str, subject: &str, act: Option<&Act>) -> Vec<Arc<Hook>> {
        let fits = |h: &&Arc<Hook>| match (&h.only, act) {
            (Some(rule), Some(act)) => rule.fits(act, false, &self.place.cwd),
            _ => true,
        };
        let all = self.all.iter();
        all.filter(|h| h.event == event && h.matcher.fits(subject))
            .filter(fits)
            .filter(|h| self.place.may_run(h))
            .cloned()
            .collect()
    }

    /// Whether anybody listens, so that nothing is put together for nobody.
    #[must_use]
    pub fn listen(&self, event: &str) -> bool {
        let known = self.place.who.moment(event, "");
        known.is_some_and(|(event, _)| self.all.iter().any(|h| h.event == event))
    }

    /// The names that the matchers of the hooks on `event` give.
    #[must_use]
    pub fn names(&self, event: &str) -> Vec<&str> {
        let all = self.all.iter().filter(|h| h.event == event);
        let names = all.filter_map(|h| match &h.matcher {
            Matcher::Names(names) => Some(names),
            _ => None,
        });
        names.flatten().map(String::as_str).collect()
    }

    /// Run the hooks for a moment, all at once, and hear what they say.
    pub async fn fire(&self, moment: Moment<'_>, cx: &Cx) -> Heard {
        let mut heard = Heard::default();
        let known = self.place.who.moment(moment.event, moment.subject);
        // What a hook looks at by itself is watched by none.
        let Some((event, subject)) = known.filter(|_| !cx.is_a_hooks) else {
            return heard;
        };
        let hooks = self.for_moment(event, subject, moment.act);
        if hooks.is_empty() {
            return heard;
        }
        let input: Arc<str> = self.place.told(event, moment.about, cx).to_string().into();
        let running = hooks.into_iter().map(|hook| {
            let run = Run {
                hook,
                place: Arc::clone(&self.place),
                input: Arc::clone(&input),
                cx: cx.clone(),
            };
            run.heard()
        });
        let all = join_all(running).await;
        for one in all {
            heard.join(one);
        }
        for note in &heard.notes {
            tracing::warn!(event, note, "a hook says");
        }
        heard
    }

    /// The variables that hooks have left for the commands of this session.
    pub async fn variables(&self) -> Vec<(OsString, OsString)> {
        variables::left_in(&run::env_file(&self.place.log), &self.place.env).await
    }
}

#[cfg(unix)]
#[cfg(test)]
mod tests;
