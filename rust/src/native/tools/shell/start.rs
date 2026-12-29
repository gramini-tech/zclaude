//! How a command is started.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde::Deserialize;
use tokio::process::Child;

use super::{Cx, Job, Jobs, Keeper, grep, locked, running};
use crate::native::boot::Places;
use crate::native::shell_env;
use crate::native::{fence, heavy};
use crate::session::pile::Piles;

/// Whom a command prints for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Plain,
    /// The model hears of each line.
    Followed,
    /// A terminal of its own.
    Screen,
}

/// How a call wants a command to run beside other work.
#[derive(Debug, Default, Deserialize)]
pub(super) struct Beside {
    #[serde(default)]
    background: bool,
    #[serde(default)]
    lines: bool,
    #[serde(default)]
    pub screen: bool,
}

impl Beside {
    pub(super) const fn kind(&self) -> Kind {
        match self {
            Self { screen: true, .. } => Kind::Screen,
            Self { lines: true, .. } => Kind::Followed,
            _ => Kind::Plain,
        }
    }

    /// Whether other work goes on from the start.
    pub(super) const fn is_apart(&self) -> bool {
        self.background || !matches!(self.kind(), Kind::Plain)
    }
}

/// How a command is started.
pub(super) struct Started {
    /// The file that is its input.
    pub from: Option<PathBuf>,
    pub is_fenced: bool,
    pub in_turn: bool,
    pub kind: Kind,
}

impl Started {
    /// For the harness itself: nobody follows it, and it takes no turn from anybody.
    pub(super) const fn quiet() -> Self {
        Self {
            from: None,
            is_fenced: true,
            in_turn: false,
            kind: Kind::Plain,
        }
    }

    /// What its keeper is told of `run`; a heavy one waits for its turn at a lock.
    fn flags(&self, run: &str, at: &Places) -> Vec<OsString> {
        let is_alone = self.in_turn && heavy::is(&at.root, run);
        let alone = is_alone.then(|| at.home.join(heavy::FILE));
        let screen = (self.kind == Kind::Screen).then(|| OsString::from("--screen"));
        let files = [("--alone", alone), ("--from", self.from.clone())];
        let files = files.into_iter().filter_map(|(flag, path)| {
            let path = path?.into();
            Some([OsString::from(flag), path])
        });
        files.flatten().chain(screen).collect()
    }
}

/// `run` as bash is told to run it.
fn in_bash(run: &str) -> Vec<OsString> {
    let mut whole = vec![shell_env::bash().to_owned()];
    whole.extend(["-o", "pipefail", "-c", &grep::ahead(run)].map(OsString::from));
    whole
}

impl Jobs {
    pub(super) async fn start(
        &self,
        run: &str,
        how: Started,
        cx: &Cx,
    ) -> std::io::Result<Arc<Job>> {
        let laws = cx.gate.laws();
        laws.fence.ready().await;
        let is_fenced = how.is_fenced && laws.fence.holds();
        let mut whole = in_bash(run);
        if is_fenced {
            whole = laws.fence.around(whole);
        }
        let mut command = self.command(how.flags(run, &laws.places), whole);
        self.set_variables(&mut command, how.kind);
        if is_fenced {
            command.env(fence::MARK, "1");
        }
        // From here to the end nothing is waited for, so no output is left without its command.
        let (pile, output) = cx.piles.grow()?;
        command
            .current_dir(&cx.cwd)
            .stdin(Stdio::piped())
            .stdout(output)
            .stderr(Stdio::piped());
        let mut child = tokio::process::Command::from(command).spawn()?;
        let hold = child.stdin.take();
        let job = Job::new(pile, run, (is_fenced, how.kind), hold);
        Ok(self.held(job, child, &cx.piles))
    }

    /// Hear a command out, and know it by its number.
    fn held(&self, job: Job, child: Child, piles: &Piles) -> Arc<Job> {
        let job = Arc::new(job);
        let heard = running::Heard {
            job: Arc::downgrade(&job),
            piles: piles.clone(),
            ended: Arc::clone(&self.ended),
        };
        tokio::spawn(heard.out(child));
        locked(&self.all).insert(job.pile.clone(), Arc::clone(&job));
        job
    }

    fn command(&self, mut args: Vec<OsString>, whole: Vec<OsString>) -> Command {
        args.push("--".into());
        args.extend(whole);
        match &self.keeper {
            Keeper::Program(program) => {
                let mut command = Command::new(program);
                command.arg("keep").args(args);
                command
            }
            #[cfg(test)]
            Keeper::Here => super::tests::keeper(args),
        }
    }
}
