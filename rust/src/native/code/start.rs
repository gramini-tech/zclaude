//! What a project has of language servers, and how one starts there.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::client::Client;
use super::known::{self, Known};
use super::seen::ending;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool::blocking;
use crate::native::boot::Places;
use crate::native::boot::settings::Settings;
use crate::native::fence::{Fence, MARK};
use crate::native::plugins;
use crate::native::shell_env;

/// A project, as far as language servers go.
pub struct Project {
    pub root: PathBuf,
    known: Vec<Known>,
    /// What a server needs to run; there is none where nothing may.
    way: Option<Way>,
}

#[derive(Clone)]
struct Way {
    at: Places,
    settings: Settings,
    home: Home,
    env: Env,
}

impl Project {
    /// Blocking. In a project that the person does not trust there is nothing.
    #[must_use]
    pub fn read(cwd: &Path, home: &Home, env: &Env) -> Self {
        let at = Places::of(cwd, home, env);
        let settings = Settings::read(&at).ok().filter(|set| set.trusted);
        let named = |settings: &Settings| {
            let plugins = plugins::on(&at, settings);
            known::of(plugins.iter().map(|plugin| &**plugin))
        };
        let known = settings.as_ref().map(named).unwrap_or_default();
        let wanted = settings.filter(|_| !known.is_empty());
        let root = at.root.clone();
        let way = wanted.map(|settings| Way {
            at,
            settings,
            home: home.clone(),
            env: env.clone(),
        });
        Self { root, known, way }
    }

    pub fn known_for(&self, path: &Path) -> Option<&Known> {
        let its = ending(path)?;
        let mut all = self.known.iter();
        all.find(|known| known.extension_to_language.contains_key(&its))
    }

    /// Start a server and hear its first answer.
    pub async fn start(&self, known: &Known) -> Option<Client> {
        let command = self.way.as_ref()?.command(known).await?;
        let mut child = tokio::process::Command::from(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .inspect_err(|error| tracing::warn!(%error, "no language server starts"))
            .ok()?;
        let (to, from) = (child.stdin.take()?, child.stdout.take()?);
        // It ends when its input does; this only takes note of it.
        tokio::spawn(async move { child.wait().await });
        let client = Client::over(from, to, known.clone(), &self.root).await;
        if client.is_none() {
            let (name, program) = (&known.name, &known.command);
            tracing::warn!(name, program, "the language server does not answer");
        }
        client
    }
}

impl Way {
    /// This program runs it, within the fence, and ends it when the daemon is gone.
    async fn command(&self, known: &Known) -> Option<Command> {
        let program = std::env::current_exe().ok()?;
        let (way, own) = (self.clone(), program.clone());
        let fence = move || {
            let Way {
                at,
                settings,
                home,
                env,
            } = way;
            Fence::new(&at, &settings, &home, &env, &own, false)
        };
        let fence = blocking(fence).await;
        fence.ready().await;
        let whole = [&known.command].into_iter().chain(&known.args);
        let whole: Vec<OsString> = whole.map(OsString::from).collect();
        let mut command = Command::new(program);
        command
            .args(["keep", "--talk", "--"])
            .args(fence.around(whole))
            .current_dir(&self.at.root)
            .env_clear()
            .envs(shell_env::whole(&self.env).await)
            .envs(self.settings.env())
            .envs(&known.env)
            .env(MARK, "1");
        Some(command)
    }
}
