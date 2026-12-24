//! The loop: ask the model, run what it calls, and again, until it has nothing left to do. Every
//! step is in the log before the next one starts, so a session goes on from any point.

use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};

use super::cancel::Cancel;
use super::model::{Model, NoReply, Reply, UNREADABLE};
use super::tools::{self, Cx, Done, Touch};
use super::window::Window;
use crate::harness::Live;
use crate::session::event::{Body, Call, Fault, Part, RunEnd, Stop, TurnEnd, calls};
use crate::session::ids::{ItemId, RequestId};
use crate::session::journal::Journal;
use crate::session::log::{LogError, Tail};

/// The most a reply may have.
const REPLY_MAX: u64 = 16_000;
/// How often a reply that ran into its limit is asked to go on.
const GO_ON: u32 = 3;
/// The same call with the same result this often gets a word, and this often ends the turn.
const REPEATS_TOLD: u32 = 3;
const REPEATS_END: u32 = 6;

pub struct Loop {
    journal: Arc<Journal>,
    live: Live,
    model: Model,
    /// The tier that is asked for.
    tier: String,
    window: Window,
    tail: Tail,
    cx: Arc<Cx>,
}

/// What the loop keeps in mind during one turn.
#[derive(Default)]
struct Mind {
    went_on: u32,
    was_empty: bool,
    last: Option<(String, Value, String)>,
    repeats: u32,
}

impl Loop {
    pub fn new(
        journal: Arc<Journal>,
        live: Live,
        model: Model,
        tier: String,
        cx: Cx,
    ) -> Result<Self, LogError> {
        let tail = Tail::of(journal.home(), &journal.opened().id, 0)?;
        Ok(Self {
            window: Window::new(journal.piles().clone()),
            journal,
            live,
            model,
            tier,
            tail,
            cx: Arc::new(cx),
        })
    }

    /// Everything that was said gets its turn. Returns when the turn's end is in the log.
    pub async fn turn(&mut self, cancel: &Cancel) -> Result<(), LogError> {
        let cx = Cx {
            cwd: self.cx.cwd.clone(),
            piles: self.cx.piles.clone(),
            cancel: cancel.clone(),
            jobs: Arc::clone(&self.cx.jobs),
        };
        self.cx = Arc::new(cx);
        let mut mind = Mind::default();
        loop {
            let Some(how) = self.step(cancel, &mut mind).await? else {
                continue;
            };
            // A turn that is done reads first what was said in the meantime.
            let upto = (how == TurnEnd::Done).then(|| self.window.seq());
            if self.journal.end(upto, how)? {
                return Ok(());
            }
        }
    }

    /// Bring the window up to the log.
    fn catch_up(&mut self) -> Result<(), LogError> {
        while let Some(event) = self.tail.event()? {
            self.window.take(&event)?;
        }
        if self.window.is_open() {
            return Ok(());
        }
        let system = json!([{ "type": "text", "text": super::SYSTEM }]).to_string();
        let tools = tools::definitions().to_string();
        let piles = self.journal.piles();
        self.journal.append(Body::Window {
            system: piles.keep(system.as_bytes())?,
            tools: piles.keep(tools.as_bytes())?,
            carried: None,
        })?;
        while let Some(event) = self.tail.event()? {
            self.window.take(&event)?;
        }
        Ok(())
    }

    /// One request and what follows from its reply; the turn's end when there is one.
    async fn step(
        &mut self,
        cancel: &Cancel,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        if cancel.is_cancelled() {
            return Ok(Some(TurnEnd::Stopped));
        }
        self.catch_up()?;
        let upto = self.window.seq();
        let body = self.window.request(&self.tier, REPLY_MAX);
        let (item, request) = (ItemId::fresh(), RequestId::fresh());
        let began = Instant::now();
        let asked = self
            .model
            .ask(body, &item, &request, &self.live, cancel)
            .await;
        let ms = millis(began);
        let replied = |parts: Vec<Part>, stop: Stop| Body::Replied {
            id: item.clone(),
            upto,
            parts,
            stop,
            request: Some(request.clone()),
        };
        let Reply { parts, stop } = match asked {
            Ok(reply) => reply,
            Err(NoReply::Cancelled(parts)) => {
                if !parts.is_empty() {
                    self.journal
                        .append_timed(replied(parts, Stop::Cut), Some(ms))?;
                }
                return Ok(Some(TurnEnd::Stopped));
            }
            Err(NoReply::TooLong) => return Ok(Some(too_long())),
            Err(NoReply::Failed(fault)) => return Ok(Some(TurnEnd::Failed(fault))),
        };
        if stop == Stop::Empty {
            // It is not kept: there is nothing in it, and a reply of only reasoning cannot be sent
            // back.
            return Ok(if std::mem::replace(&mut mind.was_empty, true) {
                Some(TurnEnd::Failed(
                    Fault::new("The model answered twice with nothing.")
                        .with_next("Say it in other words, or choose another model."),
                ))
            } else {
                None
            });
        }
        mind.was_empty = false;
        let called: Vec<Call> = calls(&parts).cloned().collect();
        self.journal
            .append_timed(replied(parts, stop.clone()), Some(ms))?;
        match stop {
            Stop::Refused => return Ok(Some(TurnEnd::Refused)),
            Stop::TooLong => return Ok(Some(too_long())),
            _ => {}
        }
        if !called.is_empty() {
            return self.run(called, mind).await;
        }
        Ok(match stop {
            Stop::Length => {
                mind.went_on += 1;
                if mind.went_on > GO_ON {
                    Some(TurnEnd::Failed(Fault::new(
                        "The reply ran into its length limit again and again.",
                    )))
                } else {
                    self.tell(
                        "length",
                        "Your reply reached its length limit. Go on exactly where it stopped.",
                    )?;
                    None
                }
            }
            Stop::Paused => None,
            _ => Some(TurnEnd::Done),
        })
    }

    fn tell(&self, key: &str, text: &str) -> Result<(), LogError> {
        self.journal
            .append(Body::Told {
                key: key.to_owned(),
                value: Value::Null,
                text: text.to_owned(),
            })
            .map(|_| ())
    }

    /// Run a reply's calls: those that only read all at once, the others one by one, in order.
    async fn run(
        &mut self,
        called: Vec<Call>,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        let mut called = called.into_iter().peekable();
        while let Some(first) = called.next() {
            let mut group = vec![first];
            while group.iter().all(is_reading) && called.peek().is_some_and(is_reading) {
                group.extend(called.next());
            }
            let mut running = tokio::task::JoinSet::new();
            for call in group {
                let (cx, journal) = (Arc::clone(&self.cx), Arc::clone(&self.journal));
                running.spawn_blocking(move || {
                    let began = Instant::now();
                    let done = run_one(&call, &cx);
                    let said = crate::session::block::say_all(&done.shown);
                    journal
                        .append_timed(
                            Body::Ran {
                                call: call.id.clone(),
                                how: done.how,
                                shown: done.shown,
                                full: done.full,
                                touched: done.touched,
                            },
                            Some(millis(began)),
                        )
                        .map(|_| (call, said))
                });
            }
            while let Some(ended) = running.join_next().await {
                match ended {
                    Ok(Ok((call, said))) => {
                        if let Some(end) = self.count(call, said, mind)? {
                            return Ok(Some(end));
                        }
                    }
                    Ok(Err(error)) => return Err(error),
                    // The tool's own code failed: the call stays without a result, which the
                    // model is told as such.
                    Err(error) => tracing::error!(%error, "a tool broke"),
                }
            }
        }
        Ok(None)
    }

    /// Watch for a model that does the same thing over and over.
    fn count(
        &self,
        call: Call,
        said: String,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        let now = (call.name, call.input, said);
        if mind.last.as_ref() == Some(&now) {
            mind.repeats += 1;
        } else {
            mind.repeats = 1;
            mind.last = Some(now);
        }
        if mind.repeats == REPEATS_TOLD {
            self.tell(
                "repeat",
                "The same call has now given the same result three times. Do something else, or say what is in the way.",
            )?;
        }
        Ok((mind.repeats >= REPEATS_END).then(|| {
            TurnEnd::Failed(Fault::new(
                "The model made the same call six times with the same result, so the turn was ended.",
            ))
        }))
    }
}

fn too_long() -> TurnEnd {
    TurnEnd::Failed(
        Fault::new("The conversation no longer fits the model.")
            .with_next("Start a new session for the rest."),
    )
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn is_reading(call: &Call) -> bool {
    tools::find(&call.name).is_none_or(|t| t.touch(&call.input) <= Touch::Reach)
}

fn run_one(call: &Call, cx: &Cx) -> Done {
    let Some(tool) = tools::find(&call.name) else {
        let names: Vec<&str> = tools::all().iter().map(|t| t.name()).collect();
        return Done::failed(format!(
            "There is no tool {:?}. There is {}.",
            call.name,
            names.join(", ")
        ));
    };
    if call.input.get(UNREADABLE).is_some() {
        return Done::failed(
            "The arguments were cut off or are not JSON, so nothing was done. Send them again, in smaller parts if they are long.",
        );
    }
    if cx.cancel.is_cancelled() {
        return Done {
            how: RunEnd::Stopped,
            ..Done::ok(vec![])
        };
    }
    tool.run(&call.input, cx)
}
