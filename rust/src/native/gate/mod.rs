//! Every call of the model passes here, and every call of a script that it runs: the person's
//! rules, their hooks, the mode, and the person themselves. What a call does is judged one act at
//! a time ([`act`]), so nothing here knows a tool.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use futures_util::future::{BoxFuture, ready};
use serde_json::{Value, json};

use self::case::{Case, Settled};
use super::boot::{Boot, Places};
use super::drive::Asker;
use super::facts;
use super::fence::Fence;
use super::opinion::{gates, signs::Signs, tally::PRODUCT};
use super::tools::input::as_meant;
use super::tools::shell::ShellEnv;
use super::tools::{Cleared, Cx, Done, Tool, Touch};
use crate::model::effort::Effort;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::block::Block;
use crate::session::event::Event;
use crate::session::ids::CallId;

pub mod act;
mod case;
mod check;
mod fixed;
mod grants;
pub mod hooks;
pub mod mode;
mod person;
mod rules;
pub mod trust;
pub mod word;

use act::{Act, Kind, numbered};
use grants::Grants;
use hooks::{Heard, Hooks, Who};
use mode::Mode;
use rules::Rules;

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
    /// How hard the person wants models to think.
    pub effort: Option<Effort>,
    /// Product settles what is wanted before anything is built, unless the project has it off.
    pub is_product_first: bool,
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

    fn run<'a>(&'a self, _: &'a Value, _: &'a Cx) -> BoxFuture<'a, Done> {
        Box::pin(ready(Done::ok(vec![])))
    }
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
                effort: None,
                is_product_first: false,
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

    /// The way to a model, for what is asked beside the session's own turns.
    #[must_use]
    pub const fn asker(&self) -> Option<&Asker> {
        self.asker.as_ref()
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
    pub async fn moment(&self, event: &str, subject: &str, more: &Value) -> Heard {
        let laws = self.laws();
        let how = self.mode().theirs();
        let heard = laws.hooks.fire(event, subject, None, how, more).await;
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
    pub async fn perform(
        &self,
        tool: &'static dyn Tool,
        id: Option<&CallId>,
        input: &Value,
        cx: &Cx,
    ) -> Done {
        let given = input.clone();
        let read = move |cx: &Cx| {
            let meant = as_meant(&tool.input(), &given)?;
            let input = tool.whole(&meant.input, cx);
            let acts = numbered(tool.acts(&input, &cx.cwd));
            Ok::<_, String>((input, acts, meant.note))
        };
        let (input, acts, note) = match cx.blocking(read).await {
            Ok(read) => read,
            Err(why) => return Done::failed(why),
        };
        let mut done = self.judged(tool, id, (input, acts), cx).await;
        done.shown.extend(note.map(Block::text));
        done
    }

    /// Do a call whose acts are known, as far as the rules, the hooks and the person let it.
    async fn judged(
        &self,
        tool: &'static dyn Tool,
        id: Option<&CallId>,
        (input, acts): (Value, Vec<Act>),
        cx: &Cx,
    ) -> Done {
        if acts.is_empty() {
            return tool.run(&input, cx).await;
        }
        let case = self.case(tool, id, cx, false).await;
        let Settled {
            input,
            acts,
            refused,
        } = match case.settle(input, acts).await {
            Ok(settled) => settled,
            Err(done) => return done,
        };
        let writes = acts.iter().filter_map(|act| match &act.kind {
            Kind::Write(path) => Some(path.clone()),
            _ => None,
        });
        let cleared = Cx {
            cleared: Cleared::Only(Arc::new(writes.collect())),
            ..cx.clone()
        };
        let mut done = tool.run(&input, &cleared).await;
        case.after(&acts, &done).await;
        done.shown.extend(refused.into_iter().map(Block::text));
        done
    }

    /// A call that another program makes with tools of its own, judged and asked for as ours are.
    /// Nothing of it can be changed: what refuses one of its acts refuses the call, and so does
    /// a hook that wants another command.
    pub async fn foreign(&self, acts: Vec<Act>, id: Option<&CallId>, cx: &Cx) -> Result<(), Done> {
        let case = self.case(&Foreign, id, cx, true).await;
        case.settle(Value::Null, acts).await.map(|_| ())
    }

    async fn case<'a>(
        &'a self,
        tool: &'static dyn Tool,
        id: Option<&'a CallId>,
        cx: &'a Cx,
        only_once: bool,
    ) -> Case<'a> {
        let laws = self.laws();
        laws.fence.ready().await;
        Case {
            gate: self,
            laws,
            tool,
            id,
            cx,
            only_once,
        }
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
        effort: boot.settings.effort(),
        is_product_first: !gates::bans::is_disabled(&boot.places.own(), PRODUCT),
    }
}

#[cfg(unix)]
#[cfg(test)]
mod tests;
