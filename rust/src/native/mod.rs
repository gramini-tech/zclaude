//! Native: the harness made here. The loop, its tools and what the model is told; the model
//! itself is reached through the daemon's router, whichever account that chooses.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use tokio::sync::Notify;

use self::wished::{Wish, Wished};
use crate::harness::plan;
use crate::harness::{
    Asks, Can, Command, GateBy, Harness, Models, Place, Ready, Rewind, Running, Start, Steer,
};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::ask::Field;
use crate::session::container::wire;
use crate::session::event::{Author, Body, Event, Fault, Later};
use crate::session::ids::{AskId, OrderId};
use crate::session::log::LogError;
use crate::session::options::{self, Chosen, MODE, TIER};
use crate::session::order::{Order, Refused, What};
use crate::session::reading::{State, read};

pub mod boot;
pub mod cancel;
pub mod changed;
pub mod clean;
pub mod code;
pub mod command;
pub mod commands;
pub mod compact;
pub mod crew;
pub mod drive;
pub mod facts;
pub mod fence;
pub mod fetched;
pub mod files;
pub mod gate;
pub mod goal;
pub mod guide;
mod hands;
pub mod heavy;
pub mod house;
pub mod keep;
pub mod mcp;
pub mod model;
pub mod opinion;
mod pause;
pub mod plugins;
pub mod prompt;
mod recover;
mod rewind;
pub mod screen;
pub mod shell_env;
mod silent;
pub mod speaker;
pub mod team;
pub mod tools;
pub mod turn;
pub mod undo;
pub mod wake;
pub mod window;
pub mod wished;
pub mod z;

use boot::Boot;
use boot::settings::Settings;
use cancel::Cancel;
use commands::{Commands, Left};
use drive::{Asker, Drive};
use gate::mode::Mode;
use gate::{Gate, Kept, hooks};
use opinion::{Past, builtin, gates};
use serde_json::{Value, json};
use team::{Brief, Team};
use tools::more::{Shelf, Way};
use tools::shell::{Jobs, Keeper};
use tools::web::Net;

/// All that a session may be told first: what holds for every model, then how to go about the work.
pub const SYSTEM: &str = concat!(
    include_str!("../../assets/prompt/system.md"),
    include_str!("../../assets/prompt/guided.md")
);

/// The most that is said of a command where they are listed.
const ABOUT_MAX: usize = 200;

pub struct Native;

impl Harness for Native {
    fn id(&self) -> &'static str {
        "native"
    }

    fn ready(&self, _: Place, _: &Env) -> Result<Ready, Fault> {
        Ok(Ready {
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            account: None,
        })
    }

    fn logs_its_work(&self) -> bool {
        true
    }

    fn can(&self, _: Place) -> Can {
        Can {
            steer: Steer::AtNextTool,
            rewind: Rewind::TalkAndFiles,
            asks: Asks::All,
            compact: true,
            wakes: true,
            commands: true,
            runs: true,
            gate: GateBy::Us,
        }
    }

    fn options(&self, _: Place) -> Vec<Field> {
        let mut all = options::fields();
        all.extend(options::limits());
        all.push(options::folders());
        all.push(options::settings());
        all
    }

    fn commands(&self, cwd: &Path, home: &Home, env: &Env) -> Vec<Command> {
        let places = boot::Places::of(cwd, home, env);
        let settings = Settings::read(&places).unwrap_or_default();
        let plugins = plugins::on(&places, &settings);
        let skills = boot::skills::read(&places, &plugins, &settings);
        let taken = skills.iter().map(|skill| skill.name.clone()).collect();
        let ours = commands::listed(&taken).map(|[name, about, takes]| Command {
            name: name.to_owned(),
            about: about.to_owned(),
            takes: takes.to_owned(),
        });
        let theirs = skills.iter().filter(|skill| !skill.is_hidden);
        let theirs = theirs.map(|skill| Command {
            about: boot::skills::first_sentence(&skill.about, ABOUT_MAX),
            name: skill.name.clone(),
            takes: skill.takes.clone(),
        });
        let servers = boot::servers::read(&places, &settings, &plugins, env);
        let servers = servers.map(|(servers, _)| servers).unwrap_or_default();
        let cache = boot::servers::cache(&places);
        let prepared = from_servers(servers, &cache);
        ours.chain(theirs).chain(prepared).collect()
    }

    fn open(&self, start: Start) -> Result<Box<dyn Running>, Fault> {
        let keeper = Keeper::Program(start.program.clone());
        begin(start, keeper)
    }
}

#[expect(clippy::needless_pass_by_value, reason = "for `map_err`")]
fn fault(error: LogError) -> Fault {
    Fault::new(error.to_string())
}

/// The way to Anthropic's own program, which makes the model calls on a Claude plan.
fn reach(start: &Start, env: &Arc<tools::shell::ShellEnv>) -> Option<plan::Reach> {
    let opened = start.journal.opened();
    let home = start.journal.home().clone();
    if opened.image.is_some() {
        return wire::outside().map(|wire| plan::Reach::Outside(wire, home));
    }
    Some(plan::Reach::Here(plan::Place {
        cdeck: start.program.clone(),
        env: Arc::clone(env),
        cwd: opened.cwd.clone(),
        folder: home.sessions().join(&opened.id.0),
        id: opened.id.clone(),
        home,
    }))
}

/// Who asks the models for the session.
fn asker(start: &Start, at: Models, env: &Arc<tools::shell::ShellEnv>, boot: &Boot) -> Asker {
    Asker::new(model::Model::new(at), reach(start, env)).switching(boot.settings.switches())
}

/// The session as hooks are told of it.
fn who(opened: &crate::session::event::Opened, brief: Option<&Brief>) -> hooks::Who {
    hooks::Who {
        id: opened.id.0.clone(),
        parent: opened.parent.as_ref().map(|parent| hooks::Parent {
            id: parent.0.clone(),
            role: brief.map_or(team::PLAIN, Brief::plain).to_owned(),
        }),
    }
}

/// The way to the models, for the work that a child was started for.
fn models(start: &Start, brief: Option<&Brief>) -> Models {
    Models {
        agent: brief.map(|brief| brief.agent().to_owned()),
        ..start.models.clone()
    }
}

/// What servers have ready to be called up, as far as they have said it before.
fn from_servers(servers: Vec<mcp::Server>, cache: &Path) -> impl Iterator<Item = Command> {
    let cards = servers.into_iter().filter_map(|server| {
        let card = tools::more::remembered(&server, cache)?;
        Some((server.name, card))
    });
    let prepared = tools::more::prompts_of(cards).into_iter();
    prepared.map(|(name, prompt)| Command {
        name,
        about: boot::skills::first_sentence(&prompt.about, ABOUT_MAX),
        takes: prompt.takes.join(" "),
    })
}

/// The role that a session has: a child's is in its brief, and the settings may name one for the
/// others.
fn role_of(boot: &mut Boot, brief: Option<&Brief>, start: &Start) -> Option<Kept> {
    let named = brief.and_then(|brief| brief.role.as_deref());
    let role = match named {
        Some(name) => boot.roles.iter().find(|role| role.name == name).cloned(),
        None if start.journal.opened().parent.is_none() => {
            boot::roles::named(&boot.settings, &boot.roles)
        }
        None => None,
    }?;
    let (form, _) = role.read(&boot.places, boot.settings.trusted).ok()?;
    let notes = boot::roles::notes(&role.name, &form, &boot.places);
    boot.take_role(&form, &start.env);
    Some(Kept {
        form: Arc::new(form),
        root: role.path.parent()?.to_owned(),
        notes,
        is_role: true,
    })
}

/// What a session starts from, with what the person has given it.
fn booted(start: &Start, events: &[Event]) -> Result<Boot, Fault> {
    let cwd = &start.journal.opened().cwd;
    let gone = || Fault::new(format!("The folder {} is not there.", cwd.display()));
    cwd.is_dir().then_some(()).ok_or_else(gone)?;
    let places =
        boot::Places::of(cwd, start.journal.home(), &start.env).with(&read::<Chosen>(events));
    let unpacked = builtin::install(&places.home);
    let mut boot = Boot::read(places, &start.env)?;
    boot.notes.extend(unpacked.err());
    Ok(boot)
}

/// Read what a session starts from, and make what its tools need.
pub(crate) fn prepare(start: &Start, keeper: Keeper) -> Result<(Boot, Asker, tools::Cx), Fault> {
    let opened = start.journal.opened();
    let events = start.journal.events().map_err(fault)?;
    let mut boot = booted(start, &events)?;
    let env = shell_env::find(&start.env, opened.terminal_path(), boot.settings.env());
    let brief = Brief::of(&events);
    let role = role_of(&mut boot, brief.as_ref(), start);
    let asker = asker(start, models(start, brief.as_ref()), &env, &boot);
    let gate = Arc::new(Gate::new(
        gate::Parts {
            home: start.journal.home().clone(),
            env: start.env.clone(),
            program: start.program.clone(),
            headless: start.place == Place::Headless,
            contained: opened.image.is_some(),
            who: who(opened, brief.as_ref()),
            shell_env: Arc::clone(&env),
            asker: Some(asker.clone()),
            events: &events,
            role,
        },
        &boot,
    ));
    let team = Arc::new(Team::new(&start.models, &start.daemon));
    let way = Way::of(&boot.places, &keeper, &env, &team, &opened.id);
    let more = Shelf::of(&boot, way);
    let cx = tools::Cx {
        cwd: opened.cwd.clone(),
        piles: start.journal.piles().clone(),
        cancel: Cancel::default(),
        journal: Arc::clone(&start.journal),
        jobs: Arc::new(Jobs::new(keeper, env)),
        past: Arc::new(Past::new(&start.env)),
        files: Arc::default(),
        undo: Arc::default(),
        more: Arc::new(more),
        net: Arc::new(Net::new(asker.clone())),
        gate,
        team,
        call: None,
        cleared: tools::Cleared::default(),
        lent: Arc::default(),
        is_a_hooks: false,
    };
    ask_and_tell(&boot, &cx).map_err(fault)?;
    Ok((boot, asker, cx))
}

/// The question whether to trust what the project brings, and what else the person is to know.
fn ask_and_tell(boot: &Boot, cx: &tools::Cx) -> Result<(), LogError> {
    let journal = &cx.journal;
    let told = |note: String| facts::tell("boot", Value::Null, note, None);
    // A child leaves this question to the session that started it.
    if journal.opened().parent.is_none()
        && let Some(ask) = gate::trust::question(boot, &journal.opened().id)
        && !journal.knows(&ask.id.0)
    {
        journal.append(Body::Asked(ask))?;
    }
    for note in boot.notes.iter().chain(&cx.gate.laws().hooks.notes) {
        journal.append(told(note.clone()))?;
    }
    Ok(())
}

/// Where scripts reach the tools, unless it cannot be made.
fn door(start: &Start, cx: &tools::Cx, cancel: &Arc<Mutex<Cancel>>) -> Option<z::Door> {
    let folder = start.journal.home().sessions();
    let folder = folder.join(&start.journal.opened().id.0);
    let door = z::Door::open(cx.clone(), Arc::clone(cancel), &start.program, &folder);
    door.inspect(|door| cx.jobs.give(door.vars()))
        .inspect_err(|error| tracing::warn!(%error, "scripts cannot call the tools"))
        .ok()
}

/// What tells the loop that there may be something to do, as the end of a command does.
fn woken_by_jobs(cx: &tools::Cx) -> Arc<Notify> {
    let wake = Arc::new(Notify::new());
    let woken = Arc::clone(&wake);
    cx.jobs.on_end(move || woken.notify_one());
    wake
}

/// The loop, which hears of what is `told` it.
fn looped(
    start: &Start,
    boot: Boot,
    asker: &Asker,
    cx: &tools::Cx,
    (wished, pause, wake): (&Wished, &pause::Pause, &Arc<Notify>),
) -> Result<turn::Loop, LogError> {
    turn::Loop::new(turn::Parts {
        journal: Arc::clone(&start.journal),
        live: start.live.clone(),
        drive: Drive::new(asker.clone()),
        chosen: read::<Chosen>(&start.journal.events()?),
        cx: cx.clone(),
        boot,
        env: start.env.clone(),
        wished: wished.clone(),
        pause: pause.clone(),
        wake: Arc::clone(wake),
    })
}

/// Start a session's loop; `keeper` is the parent of what it runs.
fn begin(start: Start, keeper: Keeper) -> Result<Box<dyn Running>, Fault> {
    let left = recover::take_up(&start.journal).map_err(fault)?;
    let (boot, asker, cx) = prepare(&start, keeper)?;
    cx.team.dismiss(left.cut);
    let wake = woken_by_jobs(&cx);
    let (wished, pause) = (Wished::default(), pause::Pause::default());
    let cancel = Arc::new(Mutex::new(Cancel::default()));
    let door = door(&start, &cx, &cancel);
    let told = (&wished, &pause, &wake);
    let inner = looped(&start, boot, &asker, &cx, told).map_err(fault)?;
    if !left.gave_up {
        wake.notify_one();
    }
    let hands = hands::Hands {
        inner,
        open: left.open,
        wakes: wake::Wakes::new(cx.clone()),
        journal: start.journal,
        wake: Arc::clone(&wake),
        cancel: Arc::clone(&cancel),
        wished: wished.clone(),
    };
    let task = tokio::spawn(hands.work());
    let keeper = crew::keeper::begin(&cx);
    let commands = Commands::new(commands::At {
        cx: cx.clone(),
        asker,
        env: start.env,
    });
    Ok(Box::new(AtWork {
        wake,
        cancel,
        wished,
        pause,
        cx,
        commands,
        task,
        keeper,
        _door: door,
    }))
}

struct AtWork {
    wake: Arc<Notify>,
    cancel: Arc<Mutex<Cancel>>,
    wished: Wished,
    pause: pause::Pause,
    cx: tools::Cx,
    commands: Commands,
    task: tokio::task::JoinHandle<()>,
    /// Looks after the list.
    keeper: tokio::task::JoinHandle<()>,
    /// Open as long as the session is at work.
    _door: Option<z::Door>,
}

impl AtWork {
    fn stop(&self) {
        self.cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cancel();
    }

    /// Stop the children at work, and wait for none.
    fn leave_children(&self, why: &str) -> Result<(), Refused> {
        let journal = &self.cx.journal;
        let at_work = journal.children_at_work();
        for child in &at_work {
            let off = team::call_off(journal, child, why);
            off.map_err(|error| Refused::Invalid(error.to_string()))?;
        }
        self.cx.team.dismiss(at_work);
        Ok(())
    }

    /// Stop the turn, and whatever would go on by itself.
    fn stop_all(&self) -> Result<(), Refused> {
        // With nothing at work it is not kept for the next turn.
        let state = self.cx.journal.now().state;
        if matches!(state, State::Working { .. } | State::Waiting) || self.wished.is_open() {
            self.stop();
        }
        let all = |_: &Later| true;
        wake::call_off(&self.cx.journal, all, "The user stopped the work")
            .map_err(|error| Refused::Invalid(error.to_string()))?;
        let cx = self.cx.clone();
        tokio::spawn(async move {
            let about = || json!({ "source": "user", "reason": "stop" });
            cx.gate.told(hooks::INTERRUPT, "user", about, &cx).await
        });
        self.leave_children("the user stopped the work")
    }

    /// Whether the hooks let the session change to the model that is wanted, where one is. They hear
    /// of it once more when it has.
    async fn may_switch(&self, what: &What) -> Result<(), Refused> {
        let What::Set { values } = what else {
            return Ok(());
        };
        let Some(to) = values.get(TIER).and_then(Value::as_str) else {
            return Ok(());
        };
        let events = self.cx.journal.history().await;
        let from = events.map(|events| read::<Chosen>(&events).tier);
        let from = from.ok().flatten();
        let about = || {
            json!({
                "from_model": from.as_deref().unwrap_or(turn::TIER), "to_model": to,
                "requested_model": to, "source": "user",
            })
        };
        let gate = &self.cx.gate;
        let heard = gate.told(hooks::SWITCH, to, about, &self.cx).await;
        if heard.denies() {
            let why = format!("a hook refused the model {to}: {}", heard.reason);
            return Err(Refused::Invalid(why));
        }
        gate.told(hooks::SWITCHED, to, about, &self.cx).await;
        Ok(())
    }

    async fn ends(&self) -> Result<(), Refused> {
        self.stop();
        self.leave_children("")?;
        let more = json!({ "reason": "other" });
        let gate = &self.cx.gate;
        let _ = gate.moment(hooks::END, "other", &more, &self.cx).await;
        Ok(())
    }

    /// Something was said, for the next request. The person does not wait for a long call to end.
    fn hears(&mut self, order: &Order) {
        let is_persons = matches!(order.by, Author::Owner { .. });
        if is_persons && self.cx.journal.opened().parent.is_none() {
            self.commands.hears(&order.id);
        }
        self.wake.notify_one();
    }

    /// Options were set. All but the mode are read from the log, at the next request.
    fn sets(&self, values: &std::collections::BTreeMap<String, Value>) {
        let mode = values.get(MODE).and_then(Value::as_str);
        if let Some(mode) = mode.and_then(Mode::of) {
            self.cx.gate.set_mode(mode);
        }
    }

    async fn carry_out(&mut self, order: &Order) -> Result<(), Refused> {
        match &order.what {
            What::Say { .. } => self.hears(order),
            What::List { .. } => self.wake.notify_one(),
            What::Answer { ask, value } => {
                let (ask, value, by) = (ask.clone(), value.clone(), order.by.clone());
                self.cx
                    .blocking(move |cx| keep(cx, &ask, &value, &by))
                    .await;
                // One that nobody waits for is read as something said.
                self.wake.notify_one();
            }
            What::Stop => {
                self.stop_all()?;
            }
            What::End => {
                self.ends().await?;
            }
            What::Set { values } => self.sets(values),
            What::Compact { keep } => {
                self.wished.set(Wish {
                    keep: keep.clone(),
                    is_leads: matches!(order.by, Author::Session { .. }),
                });
                self.wake.notify_one();
            }
            What::Rewind { to } => {
                let (to, is_wished) = (*to, self.wished.is_open());
                return self
                    .cx
                    .blocking(move |cx| rewind::to(cx, is_wished, to))
                    .await;
            }
            // It is in the log for the next request, or the commands have taken it.
            What::Note { .. } | What::Run { .. } | What::Ran { .. } => {}
            What::Other(_) => {
                return Err(Refused::Cannot(
                    "Native does not know that order.".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

/// Some answers stand for the project, and not only for whoever asked.
fn keep(cx: &tools::Cx, ask: &AskId, value: &Value, by: &Author) {
    crew::person::answered(cx, ask, value, by);
    let laws = cx.gate.laws();
    if gate::trust::answered(&laws.places, ask, value) {
        cx.gate.outdate();
    }
    if ask.0 == gates::PRODUCTION
        && let Err(error) = gates::keep_production(&laws.places, value)
    {
        tracing::warn!(%error, "whether the project is production is not kept");
    }
}

impl Running for AtWork {
    fn command<'a>(&'a mut self, order: &'a Order) -> BoxFuture<'a, Option<Result<(), Refused>>> {
        Box::pin(async move {
            if let Err(why) = self.may_switch(&order.what).await {
                return Some(Err(why));
            }
            match self.commands.take(order).await {
                Ok(Left::Prompt) => None,
                Ok(Left::Nothing) => Some(Ok(())),
                Ok(Left::Order(what)) => {
                    let order = Order {
                        id: OrderId::fresh(),
                        by: order.by.clone(),
                        what: *what,
                    };
                    let may = self.may_switch(&order.what).await;
                    let taken = may.and_then(|()| self.cx.journal.take(&order));
                    Some(match taken {
                        Ok(_) => self.carry_out(&order).await,
                        Err(refused) => Err(refused),
                    })
                }
                Err(why) => Some(Err(why)),
            }
        })
    }

    fn order<'a>(&'a mut self, order: &'a Order) -> BoxFuture<'a, Result<(), Refused>> {
        Box::pin(self.carry_out(order))
    }

    fn is_busy(&self) -> bool {
        self.cx.jobs.is_busy() || self.wished.is_open() || self.commands.is_busy()
    }

    fn stands_still(&mut self, wanted: bool) -> bool {
        self.pause.asks(wanted)
    }
}

impl Drop for AtWork {
    fn drop(&mut self) {
        let cancel = self.cancel.lock();
        cancel.unwrap_or_else(PoisonError::into_inner).leave();
        self.task.abort();
        self.keeper.abort();
    }
}

#[cfg(test)]
mod tests;
