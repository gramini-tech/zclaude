//! Every call of the model passes here, and every call of a script that it runs: the person's
//! rules, their hooks, the mode, and the person themselves. What a call does is judged one act at
//! a time ([`act`]), so nothing here knows a tool.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use futures_util::future::{BoxFuture, ready};
use serde_json::{Value, json};

use self::case::{Case, Settled};
use super::boot::waits::Waits;
use super::boot::{Boot, Places};
use super::drive::Asker;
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
pub mod check;
mod fixed;
pub mod grants;
mod hands;
mod hear;
pub mod hooks;
pub mod lent;
pub mod mode;
mod only;
pub mod person;
mod rules;
pub mod trust;
pub mod word;

use act::{Act, Kind, numbered};
use grants::Grants;
use hooks::{By, Hooks, Who};
pub use lent::{AllKept, Kept};
use mode::{Auto, Mode};
use only::Only;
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
    /// What the role asks for that the session has.
    pub role: Option<Kept>,
}

/// What the settings say, as they were read last.
pub struct Laws {
    pub places: Places,
    pub rules_text: Value,
    pub rules: Rules,
    /// The tools of the session's role, where it has only some.
    pub only: Only,
    pub hooks: Hooks,
    pub fence: Fence,
    /// The project's rules whose breach can be seen.
    pub signs: Signs,
    /// How hard the person wants models to think.
    pub effort: Option<Effort>,
    /// The project has it off that product settles what is wanted before anything is built.
    pub skips_product: bool,
    /// The person has agreed to what the project brings along.
    pub is_trusted: bool,
    pub auto: Auto,
    /// The commands in a skill's text are not run.
    pub skips_commands: bool,
    pub waits: Waits,
    /// The endings of the files that a language server knows about.
    pub code: BTreeSet<String>,
}

impl Laws {
    /// Tells of a path, with links resolved, whether nobody here reads it. `near`: where one looks.
    pub fn hidden(self: Arc<Self>, near: &Path) -> impl Fn(&Path) -> bool + Send + Sync + 'static {
        let unread = self.rules.unread(near);
        move |path| self.fence.hides(path) || unread.has(path)
    }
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
    start: Fixed,
    pub kept: AllKept,
}

/// What the laws are made from beside the settings, the same for the whole session.
struct Fixed {
    home: Home,
    env: Env,
    program: PathBuf,
    contained: bool,
    who: Who,
    shell_env: Arc<ShellEnv>,
    /// The hooks that run once and have.
    done: hooks::Done,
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
        let start = Fixed {
            home: parts.home,
            env: parts.env,
            program: parts.program,
            contained: parts.contained,
            who: parts.who,
            shell_env: parts.shell_env,
            done: hooks::Done::default(),
        };
        let kept: Vec<Kept> = parts.role.into_iter().collect();
        Self {
            laws: RwLock::new(Arc::new(start.laws(boot, &kept))),
            mode: Mutex::new(mode),
            grants,
            halted: Mutex::default(),
            is_stale: AtomicBool::new(false),
            asker: parts.asker,
            start,
            kept: AllKept::new(kept),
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
                    added: vec![],
                    given: None,
                },
                rules_text: Value::Null,
                rules: Rules::default(),
                only: Only::default(),
                hooks: Hooks::default(),
                fence: Fence::none(),
                effort: None,
                skips_product: true,
                is_trusted: true,
                skips_commands: false,
                waits: Waits::default(),
                code: BTreeSet::new(),
                auto: Auto::default(),
                signs: Signs::default(),
            })),
            mode: Mutex::new(Mode::Bypass),
            grants: Grants::default(),
            halted: Mutex::default(),
            is_stale: AtomicBool::new(false),
            asker: None,
            start: Fixed {
                home: Home::at(cwd),
                env: Env::from_pairs([]),
                program: PathBuf::new(),
                contained: false,
                who: Who::default(),
                shell_env: Arc::default(),
                done: hooks::Done::default(),
            },
            kept: AllKept::default(),
        }
    }

    /// The way to a model, for what is asked beside the session's own turns.
    #[must_use]
    pub const fn asker(&self) -> Option<&Asker> {
        self.asker.as_ref()
    }

    /// The session has a container of its own.
    #[must_use]
    pub const fn is_contained(&self) -> bool {
        self.start.contained
    }

    #[must_use]
    pub fn laws(&self) -> Arc<Laws> {
        Arc::clone(&self.laws.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Go by the settings as `boot` has read them.
    pub fn renew(&self, boot: &Boot) {
        let kept = self.kept.all();
        let laws = self.start.laws(boot, &kept);
        *self.laws.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(laws);
    }

    /// Go by the hooks of a skill from the next request on.
    pub fn keep(&self, kept: Kept) {
        if self.kept.add(kept) {
            self.outdate();
        }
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
            let unfit = tool.unfit(&input, cx);
            unfit.map_or(Ok((input, acts, meant.note)), Err)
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
        case.after(&acts, &mut done).await;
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
}

impl Fixed {
    fn laws(&self, boot: &Boot, kept: &[Kept]) -> Laws {
        let (places, settings) = (&boot.places, &boot.settings);
        let lists = ["allow", "ask", "deny"].map(|name| {
            let rules = settings.names(&format!("/permissions/{name}"));
            (name.to_owned(), json!(rules))
        });
        let role = kept.iter().find(|one| one.is_role);
        Laws {
            places: places.clone(),
            rules_text: Value::Object(lists.into_iter().collect()),
            rules: Rules::of(settings, places),
            only: role
                .map(|role| Only::of(&role.form, places))
                .unwrap_or_default(),
            hooks: self.hooks(boot, kept),
            fence: self.fence(boot, kept),
            signs: Signs::of(&boot.taught),
            effort: settings.effort(),
            skips_product: gates::bans::is_disabled(&places.own(), PRODUCT),
            is_trusted: settings.trusted,
            auto: Auto::of(settings),
            skips_commands: settings.is_on("/disableSkillShellExecution"),
            waits: Waits::of(settings),
            code: if settings.trusted {
                crate::native::code::endings(&boot.plugins)
            } else {
                BTreeSet::new()
            },
        }
    }

    fn hooks(&self, boot: &Boot, kept: &[Kept]) -> Hooks {
        let log = self.home.sessions().join(&self.who.id).join("log.jsonl");
        let env = Arc::clone(&self.shell_env);
        let mut hooks = Hooks::read(
            &boot.settings,
            &boot.plugins,
            &boot.places,
            (&self.who, log),
            (env, Arc::clone(&self.done)),
        );
        let more = kept
            .iter()
            .filter_map(|one| Some((one.form.hooks.as_ref()?, &one.root)));
        more.for_each(|(file, root)| hooks.add(file, &By::Page(root.clone())));
        hooks
    }

    fn fence(&self, boot: &Boot, kept: &[Kept]) -> Fence {
        let mut places = boot.places.clone();
        let notes = kept.iter().filter_map(|one| one.notes.clone());
        places.added.extend(notes);
        let mut fence = Fence::new(
            &places,
            &boot.settings,
            &self.home,
            &self.env,
            &self.program,
            self.contained,
        );
        if self.who.parent.is_some() {
            // One writer of the project's history: whoever started it.
            fence.shut(&places.root.join(".git"));
        }
        fence
    }
}

#[cfg(unix)]
#[cfg(test)]
mod tests;
