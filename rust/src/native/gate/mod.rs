//! Every call of the model passes here, and every call of a script that it runs: the person's
//! rules, their hooks, the mode, and the person themselves. What a call does is judged one act at
//! a time ([`act`]), so nothing here knows a tool.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use serde_json::{Value, json};

use super::boot::{Boot, Places};
use super::command::only_reads;
use super::drive::Asker;
use super::facts;
use super::fence::Fence;
use super::opinion::signs::Signs;
use super::opinion::{Wants, Work, asked, fired, gates};
use super::tools::input::as_meant;
use super::tools::shell::ShellEnv;
use super::tools::{Answer, Cleared, Cx, Done, Tool, Touch, shown_path};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::proc::side_by_side;
use crate::session::ask::{Ask, Stops, Verdict, Want};
use crate::session::block::{Block, say_all};
use crate::session::event::{Event, RunEnd};
use crate::session::ids::{AskId, CallId};

pub mod act;
mod check;
mod grants;
pub mod hooks;
pub mod mode;
mod rules;
pub mod trust;

use act::{Act, Kind, numbered};
use grants::{Grants, Need, is_guard};
use hooks::{Decision, Heard, Hooks, Who};
use mode::Mode;
use rules::{Rules, Says};

/// Why nothing but reading is done in plan mode.
const PLANNING: &str = "the session is in plan mode: only read and look into things, and write the plan. The user leaves plan mode when they agree with it";

/// A short name for some bytes, to see whether they changed.
#[must_use]
pub fn mark<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> String {
    use sha2::{Digest as _, Sha256};
    let mut all = Sha256::new();
    for part in parts {
        all.update((part.len() as u64).to_le_bytes());
        all.update(part);
    }
    crate::model::paths::hex(all.finalize().get(..8).unwrap_or_default())
}

/// What a gate is made of.
pub struct Parts<'a> {
    pub home: Home,
    pub env: Env,
    /// This program.
    pub program: PathBuf,
    /// Nobody sits in front of it.
    pub headless: bool,
    /// The session has a container of its own.
    pub contained: bool,
    pub who: Who,
    pub shell_env: Arc<ShellEnv>,
    pub asker: Option<Asker>,
    /// The session's log so far.
    pub events: &'a [Event],
}

/// What the settings say, as they were read last.
pub struct Laws {
    pub places: Places,
    pub rules_text: Value,
    pub rules: Rules,
    pub hooks: Hooks,
    pub fence: Fence,
    /// The project's rules whose breach can be seen.
    pub signs: Signs,
}

pub struct Gate {
    laws: RwLock<Arc<Laws>>,
    mode: Mutex<Mode>,
    pub grants: Grants,
    /// A hook wants the turn to end.
    halted: Mutex<Option<String>>,
    /// The person agreed to what the project brings along: the settings are to be read again.
    is_stale: AtomicBool,
    asker: Option<Asker>,
    home: Home,
    env: Env,
    program: PathBuf,
    contained: bool,
    who: Who,
    shell_env: Arc<ShellEnv>,
}

/// What is to become of an act.
#[derive(Debug, Clone, PartialEq)]
enum Word {
    Yes,
    /// Leave is needed; in auto mode a model may give it.
    Leave {
        why: String,
    },
    /// The person is to say it themselves, this once.
    Person {
        why: String,
    },
    No(String),
}

/// Stands for a call made elsewhere: nothing here shows it, changes it or runs it.
struct Foreign;

impl Tool for Foreign {
    fn name(&self) -> &'static str {
        "foreign"
    }

    fn about(&self) -> &'static str {
        ""
    }

    fn input(&self) -> Value {
        Value::Null
    }

    fn touch(&self, _: &Value) -> Touch {
        Touch::Run
    }

    fn run(&self, _: &Value, _: &Cx) -> Done {
        Done::ok(vec![])
    }
}

struct Judged {
    act: Act,
    word: Word,
    /// The command that a hook wants instead.
    instead: Option<String>,
}

impl Gate {
    #[must_use]
    pub fn new(parts: Parts<'_>, boot: &Boot) -> Self {
        let mode = Mode::at_start(&parts.home, &boot.settings, parts.headless, parts.events);
        let grants = Grants::open(
            parts.home.root().join("grants"),
            &boot.places.root,
            parts.events,
        );
        let laws = laws(
            boot,
            &parts.home,
            &parts.env,
            &parts.program,
            parts.contained,
            &parts.who,
            &parts.shell_env,
        );
        Self {
            laws: RwLock::new(Arc::new(laws)),
            mode: Mutex::new(mode),
            grants,
            halted: Mutex::default(),
            is_stale: AtomicBool::new(false),
            asker: parts.asker,
            home: parts.home,
            env: parts.env,
            program: parts.program,
            contained: parts.contained,
            who: parts.who,
            shell_env: parts.shell_env,
        }
    }

    /// One that lets everything through.
    #[cfg(test)]
    #[must_use]
    pub fn open(cwd: &Path) -> Self {
        Self {
            laws: RwLock::new(Arc::new(Laws {
                places: Places {
                    cwd: cwd.to_owned(),
                    root: cwd.to_owned(),
                    config: cwd.to_owned(),
                    login_file: cwd.to_owned(),
                    home: cwd.to_owned(),
                },
                rules_text: Value::Null,
                rules: Rules::default(),
                hooks: Hooks::default(),
                fence: Fence::none(),
                signs: Signs::default(),
            })),
            mode: Mutex::new(Mode::Bypass),
            grants: Grants::default(),
            halted: Mutex::default(),
            is_stale: AtomicBool::new(false),
            asker: None,
            home: Home::at(cwd),
            env: Env::from_pairs([]),
            program: PathBuf::new(),
            contained: false,
            who: Who::default(),
            shell_env: Arc::default(),
        }
    }

    #[must_use]
    pub fn laws(&self) -> Arc<Laws> {
        Arc::clone(&self.laws.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Go by the settings as `boot` has read them.
    pub fn renew(&self, boot: &Boot) {
        let laws = laws(
            boot,
            &self.home,
            &self.env,
            &self.program,
            self.contained,
            &self.who,
            &self.shell_env,
        );
        *self.laws.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(laws);
    }

    #[must_use]
    pub fn mode(&self) -> Mode {
        *self.mode.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_mode(&self, mode: Mode) {
        *self.mode.lock().unwrap_or_else(PoisonError::into_inner) = mode;
    }

    pub fn outdate(&self) {
        self.is_stale.store(true, Ordering::SeqCst);
    }

    /// Whether the settings have to be read again; asked once.
    pub fn take_stale(&self) -> bool {
        self.is_stale.swap(false, Ordering::SeqCst)
    }

    /// Why a hook wants the turn to end, once.
    pub fn take_halt(&self) -> Option<String> {
        let mut halted = self.halted.lock().unwrap_or_else(PoisonError::into_inner);
        halted.take()
    }

    /// Run the hooks for a moment that is no call.
    #[must_use]
    pub fn moment(&self, event: &str, subject: &str, more: &Value) -> Heard {
        let laws = self.laws();
        let heard = laws
            .hooks
            .fire(event, subject, None, self.mode().theirs(), more);
        self.halt(&heard);
        heard
    }

    fn halt(&self, heard: &Heard) {
        if let Some(why) = &heard.halt {
            let mut halted = self.halted.lock().unwrap_or_else(PoisonError::into_inner);
            *halted = Some(why.clone());
        }
    }

    /// Do a call, as far as it may be done.
    pub fn perform(&self, tool: &dyn Tool, id: Option<&CallId>, input: &Value, cx: &Cx) -> Done {
        let input = &tool.whole(&as_meant(&tool.input(), input), cx);
        let acts = numbered(tool.acts(input, &cx.cwd));
        if acts.is_empty() {
            return tool.run(input, cx);
        }
        let laws = self.laws();
        let settled = self.settle(tool, id, input, acts, &laws, cx, false);
        let (input, acts, refused) = match settled {
            Ok(settled) => settled,
            Err(done) => return done,
        };
        let writes = acts.iter().filter_map(|act| match &act.kind {
            Kind::Write(path) => Some(path.clone()),
            _ => None,
        });
        let cx = Cx {
            cleared: Cleared::Only(Arc::new(writes.collect())),
            ..cx.clone()
        };
        let mut done = tool.run(&input, &cx);
        self.after(id, &acts, &done, &laws, &cx);
        done.shown.extend(refused.into_iter().map(Block::text));
        done
    }

    /// A call that another program makes with tools of its own, judged and asked for as ours are.
    /// Nothing of it can be changed: what refuses one of its acts refuses the call, and so does
    /// a hook that wants another command.
    pub fn foreign(&self, acts: &[Act], id: Option<&CallId>, cx: &Cx) -> Result<(), Done> {
        let laws = self.laws();
        self.settle(&Foreign, id, &Value::Null, acts.to_vec(), &laws, cx, true)
            .map(|_| ())
    }

    /// The input that may be run, its acts, and what of it was refused.
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    fn settle(
        &self,
        tool: &dyn Tool,
        id: Option<&CallId>,
        input: &Value,
        acts: Vec<Act>,
        laws: &Laws,
        cx: &Cx,
        only_once: bool,
    ) -> Result<(Value, Vec<Act>, Vec<String>), Done> {
        let mut input = input.clone();
        let judge = |act: Act| self.judge(act, id, laws, cx);
        let mut judged: Vec<Judged> = if acts.len() > 1 && laws.hooks.listen(hooks::BEFORE) {
            side_by_side(acts, judge)
        } else {
            acts.into_iter().map(judge).collect()
        };
        if let Some(why) = judged.iter().find_map(|j| j.instead.as_ref()) {
            input = tool.with_command(&input, why).ok_or_else(|| {
                denied("a hook wants another command, and this call cannot be changed".to_owned())
            })?;
        }
        if self.mode() == Mode::Auto {
            self.check(&mut judged, laws, cx);
        }
        let mut refused = Vec::new();
        let mut parts = Vec::new();
        judged.retain(|one| {
            let Word::No(why) = &one.word else {
                return true;
            };
            refused.push(format!("{}: {why}", said_of(&one.act, &cx.cwd)));
            parts.push(one.act.part);
            false
        });
        if !parts.is_empty() {
            let rest = tool.without(&input, &parts).filter(|_| !judged.is_empty());
            input = rest.ok_or_else(|| denied(refused.join("\n")))?;
            for line in &mut refused {
                line.insert_str(0, "Refused: ");
            }
        }
        self.ask(tool, &input, &judged, laws, cx, only_once)?;
        let acts = judged.into_iter().map(|j| j.act).collect();
        Ok((input, acts, refused))
    }

    fn judge(&self, act: Act, id: Option<&CallId>, laws: &Laws, cx: &Cx) -> Judged {
        let mut one = Judged {
            act,
            word: Word::Yes,
            instead: None,
        };
        if let Kind::Read(path) | Kind::Write(path) = &one.act.kind
            && laws.fence.hides(path)
        {
            one.word = Word::No("logins are kept there".to_owned());
            return one;
        }
        let by_rule = |rule: &str| format!("the rule {rule} of the settings");
        if let Says::Deny(rule) = laws.rules.say(&one.act) {
            one.word = Word::No(format!("{} refuses it", by_rule(&rule)));
            return one;
        }
        let about = asked::before(&one.act, id, cx);
        let mode = self.mode();
        let heard = laws.hooks.fire(
            hooks::BEFORE,
            &one.act.tool,
            Some(&one.act),
            mode.theirs(),
            &about,
        );
        self.pass_on(&heard, cx);
        if heard.denies() {
            one.word = Word::No(heard.reason);
            return one;
        }
        if let Some(wanted) = heard.updated.filter(|wanted| *wanted != one.act.input) {
            let command = wanted.get("command").and_then(Value::as_str);
            let (Kind::Run { outside, .. }, Some(command)) = (&one.act.kind, command) else {
                one.word = Word::No(format!("a hook wants it to be {wanted}"));
                return one;
            };
            one.instead = Some(command.to_owned());
            let part = one.act.part;
            one.act = Act::run(command, outside.clone()).with(
                &wanted,
                &[
                    ("timeout", "timeout"),
                    ("run_in_background", "run_in_background"),
                ],
            );
            one.act.part = part;
        }
        // Asked again: the command may be another one now.
        let says = laws.rules.say(&one.act);
        one.word = match says {
            Says::Deny(rule) => Word::No(format!("{} refuses it", by_rule(&rule))),
            Says::Ask(rule) => Word::Person {
                why: format!("{} asks for it", by_rule(&rule)),
            },
            _ if heard.decision == Some(Decision::Ask) => Word::Person { why: heard.reason },
            _ => {
                let allowed = says == Says::Allow || heard.decision == Some(Decision::Allow);
                self.by_mode(&one.act, mode, allowed, laws)
            }
        };
        if !matches!(one.word, Word::No(_))
            && let Some(held) = by_opinion(&one.act, laws, cx)
        {
            one.word = held;
        }
        one
    }

    fn by_mode(&self, act: &Act, mode: Mode, allowed: bool, laws: &Laws) -> Word {
        let fence = &laws.fence;
        let why = match &act.kind {
            Kind::Read(_) | Kind::Reach(_) => return Word::Yes,
            _ if mode == Mode::Bypass => return Word::Yes,
            Kind::Run { command, outside } => {
                if outside.is_none() && only_reads(command) {
                    return Word::Yes;
                }
                if mode == Mode::Plan {
                    return Word::No(PLANNING.to_owned());
                }
                match (outside, fence.missing()) {
                    (None, None) => return Word::Yes,
                    (None, Some(_)) if allowed => return Word::Yes,
                    (None, Some(missing)) => {
                        format!("nothing holds commands inside the project: {missing}")
                    }
                    (Some(why), _) => {
                        let why = why.trim_end().trim_end_matches('.');
                        format!("it has to run outside the fence: {why}")
                    }
                }
            }
            Kind::Write(path) => {
                let is_plan = path.starts_with(act::real(&laws.places.config.join("plans")));
                if is_plan || (allowed && mode != Mode::Plan) {
                    return Word::Yes;
                }
                if mode == Mode::Plan {
                    return Word::No(PLANNING.to_owned());
                }
                if is_guard(path) {
                    "it decides what may be done here".to_owned()
                } else if !fence.may_write(path) {
                    "it is outside the project".to_owned()
                } else if mode >= Mode::Edits {
                    return Word::Yes;
                } else {
                    "it changes the project's files".to_owned()
                }
            }
            Kind::Other if allowed => return Word::Yes,
            Kind::Other => "what it does is known only to who made it".to_owned(),
        };
        if self.grants.hold(&Need::of(act, fence.named())) {
            return Word::Yes;
        }
        Word::Leave { why }
    }

    /// Auto mode: let a model judge what would need the person's leave.
    fn check(&self, judged: &mut [Judged], laws: &Laws, cx: &Cx) {
        let is_open = |j: &&mut Judged| matches!(j.word, Word::Leave { .. });
        let mut open: Vec<&mut Judged> = judged.iter_mut().filter(is_open).collect();
        let Some(asker) = self.asker.as_ref().filter(|_| !open.is_empty()) else {
            return;
        };
        let context = json!({
            "permission_mode": Mode::Auto.word(),
            "cwd": cx.cwd,
            "trusted_directories": laws.fence.named(),
            "rules": laws.rules_text,
        });
        let acts: Vec<&Act> = open.iter().map(|j| &j.act).collect();
        let outcome = cx.journal.events().map_err(|e| e.to_string());
        let outcome = outcome.and_then(|events| {
            tokio::runtime::Handle::current()
                .block_on(check::judge(asker, &acts, &events, &context, &cx.cancel))
        });
        for one in &mut open {
            let word = match &outcome {
                Ok(flags) => match flags.get(&one.act.part) {
                    Some(None) => Word::Yes,
                    Some(Some(why)) => Word::No(format!("the command check refused it: {why}")),
                    None => continue,
                },
                Err(why) => {
                    let Word::Leave { why: needed } = &one.word else {
                        continue;
                    };
                    Word::Leave {
                        why: format!("{needed}; no model could check it ({why})"),
                    }
                }
            };
            one.word = word;
        }
    }

    /// Ask the person for what is left, all of a call at once.
    fn ask(
        &self,
        tool: &dyn Tool,
        input: &Value,
        judged: &[Judged],
        laws: &Laws,
        cx: &Cx,
        only_once: bool,
    ) -> Result<(), Done> {
        let mut open = Vec::new();
        for one in judged {
            let (Word::Leave { why } | Word::Person { why }) = &one.word else {
                continue;
            };
            let more = json!({ "tool_name": one.act.tool, "tool_input": one.act.input });
            let heard = laws.hooks.fire(
                hooks::PERMISSION,
                &one.act.tool,
                Some(&one.act),
                self.mode().theirs(),
                &more,
            );
            self.pass_on(&heard, cx);
            match heard.decision {
                Some(Decision::Allow) => {}
                Some(Decision::Deny) => return Err(denied(heard.reason)),
                _ => open.push((one, why)),
            }
        }
        if open.is_empty() {
            return Ok(());
        }
        let shown = tool.preview(input, cx).map_err(Done::failed)?;
        let ask = self.question(&open, shown, laws, cx, only_once);
        self.notice(&ask.title, laws);
        let asked = ask.clone();
        match cx.hear(ask) {
            Err(error) => Err(Done::failed(error.to_string())),
            Ok(Answer::Stopped) => Err(Done::stopped()),
            Ok(Answer::Nobody) => Err(denied("nobody answered whether it may be done".to_owned())),
            Ok(Answer::Given(answer)) => match asked.verdict(&answer) {
                Verdict::Allow(grant) => {
                    self.grants.add(&grant);
                    Ok(())
                }
                Verdict::Deny(words) if words.trim().is_empty() => {
                    Err(denied("the user said no".to_owned()))
                }
                Verdict::Deny(words) => Err(denied(format!("the user said no: {words}"))),
            },
        }
    }

    fn question(
        &self,
        open: &[(&Judged, &String)],
        shown: Vec<Block>,
        laws: &Laws,
        cx: &Cx,
        only_once: bool,
    ) -> Ask {
        let of = |one: &Judged| Need::of(&one.act, laws.fence.named());
        let needs: Vec<Need> = open.iter().map(|(one, _)| of(one)).collect();
        let for_longer = !only_once
            && open
                .iter()
                .all(|(one, _)| matches!(one.word, Word::Leave { .. }));
        let mut why: Vec<Block> = Vec::new();
        for (one, reason) in open {
            why.push(Block::text(format!(
                "{}: {reason}.",
                said_of(&one.act, &cx.cwd)
            )));
            match &one.act.kind {
                Kind::Run { command, .. } => why.push(Block::Code {
                    text: command.clone(),
                    lang: Some("bash".to_owned()),
                    at: None,
                }),
                Kind::Other => why.push(Block::Code {
                    text: serde_json::to_string_pretty(&one.act.input).unwrap_or_default(),
                    lang: Some("json".to_owned()),
                    at: None,
                }),
                _ => {}
            }
        }
        why.extend(shown);
        let title = match open {
            [(one, _)] => format!("{}?", said_of(&one.act, &cx.cwd)),
            many => format!("Do these {} things?", many.len()),
        };
        Ask {
            id: AskId::fresh(),
            from: cx.journal.opened().id.clone(),
            about: None,
            title,
            why,
            want: Want::Permit {
                grants: self.grants.offer(&needs, for_longer),
            },
            recommended: None,
            undoable: false,
            stops: Stops::All,
            until_ms: None,
        }
    }

    /// Hooks that tell the person somewhere else are not waited for.
    fn notice(&self, title: &str, laws: &Laws) {
        if !laws.hooks.listen(hooks::NOTICE) {
            return;
        }
        let kind = "permission_prompt";
        let about = json!({ "message": title, "notification_type": kind });
        let (all, mode) = (self.laws(), self.mode().theirs());
        std::thread::spawn(move || all.hooks.fire(hooks::NOTICE, kind, None, mode, &about));
    }

    /// Tell the model and the person what hooks said besides their decision.
    fn pass_on(&self, heard: &Heard, cx: &Cx) {
        self.halt(heard);
        for text in &heard.context {
            let told = facts::tell("hook", Value::Null, text.clone(), None);
            if let Err(error) = cx.journal.append(told) {
                tracing::warn!(%error, "what a hook said is lost");
            }
        }
    }

    fn after(&self, id: Option<&CallId>, acts: &[Act], done: &Done, laws: &Laws, cx: &Cx) {
        let is_ok = done.how == RunEnd::Ok;
        let event = if is_ok {
            hooks::AFTER
        } else {
            hooks::AFTER_FAILURE
        };
        if !laws.hooks.listen(event) {
            return;
        }
        let text = say_all(&done.shown);
        for act in acts {
            let response = if matches!(act.kind, Kind::Run { .. }) {
                json!({ "stdout": text, "stderr": "", "interrupted": done.how == RunEnd::Stopped })
            } else {
                json!({ "content": text })
            };
            let mut about =
                json!({ "tool_name": act.tool, "tool_input": act.input, "tool_use_id": id });
            if let Some(all) = about.as_object_mut() {
                if is_ok {
                    all.insert("tool_response".to_owned(), response);
                } else {
                    all.insert("error".to_owned(), json!(text));
                }
            }
            let mode = self.mode().theirs();
            let mut heard = laws.hooks.fire(event, &act.tool, Some(act), mode, &about);
            if heard.denies() {
                // It has happened: the reason is for the model to act on.
                heard.context.insert(0, std::mem::take(&mut heard.reason));
            }
            self.pass_on(&heard, cx);
        }
    }
}

fn laws(
    boot: &Boot,
    home: &Home,
    env: &Env,
    program: &Path,
    contained: bool,
    who: &Who,
    shell_env: &Arc<ShellEnv>,
) -> Laws {
    let places = &boot.places;
    let log = home.sessions().join(&who.id).join("log.jsonl");
    let lists = ["allow", "ask", "deny"].map(|name| {
        let rules = boot.settings.names(&format!("/permissions/{name}"));
        (name.to_owned(), json!(rules))
    });
    let mut fence = Fence::new(places, &boot.settings, home, env, program, contained);
    if who.parent.is_some() {
        // One writer of the project's history: whoever started it.
        fence.shut(&places.root.join(".git"));
    }
    Laws {
        places: places.clone(),
        rules_text: Value::Object(lists.into_iter().collect()),
        rules: Rules::of(&boot.settings, places),
        hooks: Hooks::read(
            &boot.settings,
            &boot.plugins,
            places,
            who,
            log,
            Arc::clone(shell_env),
        ),
        fence,
        signs: Signs::of(&boot.taught),
    }
}

/// What a rule of cdeck's own holds, by what the session and the project show.
fn by_opinion(act: &Act, laws: &Laws, cx: &Cx) -> Option<Word> {
    let judged = |work: &Work<'_>| gates::gate(work, &laws.places.root, act);
    let Some(held) = cx.past.judge(cx, judged)? else {
        let (place, line) = laws.signs.refuses(act, &laws.places.root)?;
        if let Err(error) = cx.journal.append(fired(place, Wants::Leave, &[], "")) {
            tracing::warn!(%error, "that a rule fired is not in the log");
        }
        return Some(Word::No(format!("{line} ({place})")));
    };
    if let Err(error) = cx.journal.append(held.body(act, &cx.cwd)) {
        tracing::warn!(%error, "that a rule fired is not in the log");
    }
    let why = format!("{} ({})", held.why, held.rule);
    Some(if held.may_ask {
        Word::Person { why }
    } else {
        Word::No(why)
    })
}

fn denied(why: String) -> Done {
    Done {
        how: RunEnd::Denied(why),
        ..Done::ok(vec![])
    }
}

/// An act in a few words.
fn said_of(act: &Act, cwd: &Path) -> String {
    match &act.kind {
        Kind::Read(path) => format!("Read {}", shown_path(cwd, path)),
        Kind::Write(path) => format!("Change {}", shown_path(cwd, path)),
        Kind::Run { command, .. } => {
            let line = command.lines().next().unwrap_or_default();
            let cut: String = line.chars().take(80).collect();
            let more = if cut.len() < command.len() { " .." } else { "" };
            format!("Run `{cut}{more}`")
        }
        Kind::Reach(address) if !address.is_empty() => format!("Fetch {address}"),
        Kind::Reach(_) | Kind::Other => format!("Use {}", act.tool),
    }
}

#[cfg(unix)]
#[cfg(test)]
mod tests;
