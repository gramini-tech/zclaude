//! A terminal that the person's own window holds: what runs there is a child of the program in that
//! window and ends with it. The daemon is told of it as of any other, so the session hears how it ends.

use std::ffi::OsString;
use std::sync::Arc;

use futures_util::stream;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::given::Given;
use super::holder::Holder;
use super::page::look;
use super::{Lock, kept, ticket};
use crate::model::env::Env;
use crate::wire::made::{Drawn, Typed};

/// So many pieces wait for the window to draw them.
const WAIT: usize = 16;

/// What a window types, and what it is shown.
pub struct Page {
    pub typed: mpsc::Sender<Typed>,
    pub drawn: mpsc::Receiver<Drawn>,
}

pub struct Here {
    run: Runtime,
    holder: Arc<Holder>,
    /// Until the daemon has heard of the end.
    tells: JoinHandle<()>,
}

impl Here {
    /// Open one as `given` says, with the `key` that the daemon makes its tickets from. `first`: the program
    /// that is the first one in it.
    pub fn open(given: Given, key: &str, env: &Env, first: Vec<OsString>) -> anyhow::Result<Self> {
        let run = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let given = Given {
            ticket: ticket(key, &kept::fresh()),
            ..given
        };
        let holder = Arc::new(run.block_on(Holder::begin(given, env, first))?);
        let held = Arc::clone(&holder);
        let tells = run.spawn(async move { held.stays().await });
        Ok(Self { run, holder, tells })
    }

    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.holder.terminal().facts.borrow().locked
    }

    /// Unlock `sudo`. Why it stays locked, where it does.
    pub fn unlocks(&self, password: String) -> Option<String> {
        match self.run.block_on(self.holder.is_unlocked(Some(password))) {
            Lock::Open => None,
            Lock::Shut => Some("It wants a password.".to_owned()),
            Lock::Refused(why) => Some(why),
        }
    }

    /// Look at it.
    #[must_use]
    pub fn page(&self) -> Page {
        let (typed, hears) = mpsc::channel(WAIT);
        let (to, drawn) = mpsc::channel(WAIT);
        let of = Arc::clone(&self.holder);
        let hears = Box::pin(stream::unfold(hears, |mut hears| async {
            Some((Ok(hears.recv().await?), hears))
        }));
        self.run
            .spawn(async move { look(of.terminal(), hears, to).await });
        Page { typed, drawn }
    }

    /// End what still runs there, and wait until the daemon knows how it ended.
    pub fn ends(self) {
        self.run.block_on(async {
            let of = self.holder.terminal();
            let has_ended = of.facts.borrow().ended.is_some();
            if !has_ended {
                of.front.ends().await;
            }
            let _ = tokio::time::timeout(super::holder::REACH, self.tells).await;
        });
        self.run.shutdown_background();
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::super::given::Asked;
    use super::super::testkit::{first_with, sudo_in, typed_into};
    use super::*;

    #[test]
    fn a_command_waits_for_the_password_and_then_has_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let command = "if false; then sudo true; fi; read -r said; echo by-$said; exit 3";
        let given = Given {
            daemon: "http://127.0.0.1:9".to_owned(),
            folder: dir.path().to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            asked: Some(Asked::by_the_person(command.to_owned())),
            ..Given::default()
        };
        let env = Env::from_pairs([("SHELL", "/bin/sh"), ("HOME", &given.folder)]);
        let here = Here::open(given, "key", &env, first_with(&sudo_in(dir.path()))).unwrap();
        assert!(here.is_locked());
        let refused = here.unlocks("wrong".to_owned());
        assert_eq!(refused.as_deref(), Some("1 incorrect password attempt"));
        assert_eq!(here.unlocks("right".to_owned()), None);
        assert!(!here.is_locked());

        let (drawn, code) = typed_into(here.page(), "hand\n");
        assert!(drawn.contains("by-hand"), "{drawn}");
        assert_eq!(code, 3);
    }
}
