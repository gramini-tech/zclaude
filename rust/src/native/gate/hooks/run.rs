//! Running a hook, whatever it does.

use std::ffi::OsStr;
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{BoxFuture, OptionFuture};

use super::heard::Heard;
use super::hook::Hook;
use super::way::Way;
use super::{Place, asked, web};
use crate::model::proc::{self, Ran};
use crate::native::shell_env;
use crate::native::tools::Cx;
use crate::session::block::Block;
use crate::session::event::{Author, Body};
use crate::session::ids::ItemId;
use crate::session::log::LogError;

/// What came of one.
pub(super) enum Came {
    /// It ended well, and printed this.
    Said(String),
    Refused(String),
    Failed(String),
}

impl Came {
    fn heard(self, hook: &Hook) -> Heard {
        match self {
            Self::Said(text) => Heard::said(&hook.event, &text),
            Self::Refused(why) => Heard::refused(&why),
            Self::Failed(why) => failed(hook, &why),
        }
    }
}

/// What one hook needs to run.
#[derive(Clone)]
pub(super) struct Run {
    pub hook: Arc<Hook>,
    pub place: Arc<Place>,
    /// What it is told.
    pub input: Arc<str>,
    pub cx: Cx,
}

impl Run {
    /// Run it, or begin to where nothing waits for it.
    pub(super) async fn heard(self) -> Heard {
        let whole = self.hook.is_waited_for().then(|| self.clone().whole());
        let whole = OptionFuture::from(whole).await;
        whole.unwrap_or_else(|| self.begin())
    }

    /// What it says comes with the next request, or at once where it is to wake the model.
    fn begin(self) -> Heard {
        tokio::spawn(async move {
            let heard = self.clone().whole().await;
            self.cx.gate.pass_on(&heard, &self.cx);
            let wakes = self.hook.wakes() && heard.denies();
            let woken = wakes.then(|| wake(&heard.reason, &self.cx));
            if let Some(Err(error)) = woken {
                tracing::warn!(%error, "what a hook said is lost");
            }
        });
        Heard::default()
    }

    async fn whole(self) -> Heard {
        let limit = self.hook.time();
        let came = tokio::time::timeout(limit, self.came(limit)).await;
        let late = |_| Came::Failed(format!("it took longer than {} s", limit.as_secs()));
        came.unwrap_or_else(late).heard(&self.hook)
    }

    /// Boxed: a hook may look around with the tools that hooks watch.
    fn came(&self, limit: Duration) -> BoxFuture<'_, Came> {
        match &self.hook.way {
            Way::Command {
                run,
                args,
                is_powershell,
            } => {
                let command = command(run, args.as_deref(), *is_powershell);
                Box::pin(self.commanded(command, limit))
            }
            Way::Address(address) => Box::pin(web::sent(address, self)),
            Way::Tool {
                server,
                tool,
                input,
            } => Box::pin(asked::of_a_tool(server, tool, input, self)),
            Way::Model {
                prompt,
                tier,
                looks,
            } => {
                let question = asked::question(prompt, &self.input);
                if *looks {
                    Box::pin(asked::by_looking(question, *tier, &self.cx))
                } else {
                    Box::pin(asked::of_a_model(question, *tier, &self.cx))
                }
            }
        }
    }

    async fn commanded(&self, mut command: Command, limit: Duration) -> Came {
        let place = &self.place;
        if let Some(env) = shell_env::wait(&place.env).await {
            command.env_clear().envs(env.iter().cloned());
        }
        command
            .current_dir(&place.cwd)
            .env("CLAUDE_PROJECT_DIR", &place.root)
            .env("CLAUDE_CONFIG_DIR", &place.config)
            .envs(self.hook.by.folders())
            .envs(self.hook.by.settings());
        if let Some(file) = place.sets_variables(&self.hook.event) {
            command.env("CLAUDE_ENV_FILE", file);
        }
        crate::native::keep::group::own(&mut command);
        // What is left of its time once the variables are there.
        let ran = proc::awaited(command, Some(self.input.to_string()), limit).await;
        ended(ran, limit)
    }
}

/// The program that runs it.
fn command(run: &str, args: Option<&[String]>, is_powershell: bool) -> Command {
    match (args, is_powershell) {
        (Some(args), _) => started(run, args),
        (None, true) => {
            let program = if cfg!(windows) { "powershell" } else { "pwsh" };
            started(program, &["-NoProfile", "-NonInteractive", "-Command", run])
        }
        (None, false) => by_shell(run),
    }
}

fn started(program: &str, args: &[impl AsRef<OsStr>]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    command
}

fn by_shell(run: &str) -> Command {
    let shell = cfg!(windows).then(shell_env::bash);
    shell_env::command(shell.unwrap_or("sh".as_ref()), &["-c".into(), run.into()])
}

fn ended(ran: io::Result<Ran>, limit: Duration) -> Came {
    let ran = match ran {
        Ok(ran) => ran,
        Err(error) => return Came::Failed(error.to_string()),
    };
    if ran.timed_out {
        return Came::Failed(format!("it took longer than {} s", limit.as_secs()));
    }
    let last = || ran.text().lines().last().unwrap_or_default().to_owned();
    match ran.code {
        Some(0) => Came::Said(ran.stdout),
        Some(2) if ran.stderr.trim().is_empty() => {
            Came::Refused("a hook refused it, without a reason".to_owned())
        }
        Some(2) => Came::Refused(ran.stderr),
        Some(code) => Came::Failed(format!("exit code {code}: {}", last())),
        None => Came::Failed(format!("it was ended: {}", last())),
    }
}

/// One that broke. A guard refuses: what it would have said is not known.
fn failed(hook: &Hook, why: &str) -> Heard {
    let name: String = hook.way.words().chars().take(120).collect();
    let note = format!("The hook `{name}` on {} failed: {why}", hook.event);
    let refused = hook.guards.then(|| {
        let why = format!("{note}. What it guards is not known, so nothing was done.");
        Heard::refused(&why)
    });
    let mut heard = refused.unwrap_or_default();
    heard.notes.push(note);
    heard
}

/// Begin a turn with why a hook refused what is done already.
fn wake(why: &str, cx: &Cx) -> Result<(), LogError> {
    cx.journal.append(Body::Said {
        id: ItemId::fresh(),
        by: Author::Harness,
        content: vec![Block::text(format!("A hook says: {why}"))],
    })?;
    cx.jobs.wake();
    Ok(())
}

/// Where a hook of the session's may leave variables for the commands after it.
pub(super) fn env_file(log: &std::path::Path) -> PathBuf {
    log.with_file_name("hook-env.sh")
}
