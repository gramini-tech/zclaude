//! How servers are started, and what they get from this session.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::super::shell::{Keeper, ShellEnv};
use crate::model::proc;
use crate::native::boot::Places;
use crate::native::boot::servers::cache;
use crate::native::mcp::{Host, Need};
use crate::native::shell_env;
use crate::native::team::Team;
use crate::session::ids::SessionId;

/// How long a command may take that says a server's headers.
const HELPER: Duration = Duration::from_secs(10);

/// What a session gives the servers that it starts.
#[derive(Debug, Clone)]
pub struct Way {
    pub keeper: Keeper,
    pub env: Arc<ShellEnv>,
    /// The project's folder.
    pub root: PathBuf,
    /// Where what servers offer is remembered, by what their configuration is.
    pub cache: PathBuf,
    /// The daemon, which has the person's logins.
    pub team: Arc<Team>,
    pub own: SessionId,
}

impl Way {
    #[must_use]
    pub fn of(
        at: &Places,
        keeper: &Keeper,
        env: &Arc<ShellEnv>,
        team: &Arc<Team>,
        own: &SessionId,
    ) -> Self {
        Self {
            keeper: keeper.clone(),
            env: Arc::clone(env),
            root: at.root.clone(),
            cache: cache(at),
            team: Arc::clone(team),
            own: own.clone(),
        }
    }

    async fn variables(&self) -> Option<&Vec<(OsString, OsString)>> {
        #[cfg(test)]
        if matches!(self.keeper, Keeper::Here) {
            return None;
        }
        shell_env::wait(&self.env).await
    }

    /// `command` as it runs for this project.
    async fn at_home(&self, mut command: Command) -> Command {
        command.current_dir(&self.root);
        if let Some(env) = self.variables().await {
            command.env_clear().envs(env.iter().cloned());
        }
        command.env("CLAUDE_PROJECT_DIR", &self.root);
        command
    }

    async fn helped(
        &self,
        name: &str,
        url: &str,
        helper: &str,
    ) -> Result<BTreeMap<String, String>, String> {
        let shell = shell_env::command(shell_env::bash(), &["-c".into(), helper.into()]);
        let mut command = self.at_home(shell).await;
        command
            .env("CLAUDE_CODE_MCP_SERVER_NAME", name)
            .env("CLAUDE_CODE_MCP_SERVER_URL", url);
        crate::native::keep::group::own(&mut command);
        let failed = |why: String| format!("its headersHelper failed: {why}");
        let ran = proc::awaited(command, None, HELPER).await;
        let ran = ran.map_err(|error| failed(error.to_string()))?;
        if ran.timed_out {
            return Err(failed(format!(
                "it took longer than {} s",
                HELPER.as_secs()
            )));
        }
        if !ran.ok {
            let last = ran
                .stderr
                .trim()
                .lines()
                .last()
                .unwrap_or("no reason given");
            return Err(failed(last.chars().take(200).collect()));
        }
        // What it said may hold a key, so it is not shown.
        serde_json::from_str(&ran.stdout)
            .map_err(|_| failed("it did not say an object of text values".to_owned()))
    }
}

impl Host for Way {
    fn folder(&self) -> &Path {
        &self.root
    }

    fn session(&self) -> &str {
        self.own.as_str()
    }

    fn command<'a>(&'a self, program: &'a str, args: &'a [String]) -> BoxFuture<'a, Command> {
        let mut command = match &self.keeper {
            Keeper::Program(cdeck) => {
                let mut command = Command::new(cdeck);
                command.args(["keep", "--talk", "--", program]);
                command
            }
            #[cfg(test)]
            Keeper::Here => Command::new(program),
        };
        command.args(args);
        Box::pin(self.at_home(command))
    }

    fn token(&self, need: Need) -> BoxFuture<'_, Result<Option<String>, String>> {
        Box::pin(async move {
            let mut asked = json!(need);
            if let Some(asked) = asked.as_object_mut() {
                asked.insert("step".to_owned(), "token".into());
            }
            let said = self.team.server_login(&self.own, &asked).await?;
            Ok(said.get("token").and_then(Value::as_str).map(str::to_owned))
        })
    }

    fn headers<'a>(
        &'a self,
        name: &'a str,
        url: &'a str,
        helper: &'a str,
    ) -> BoxFuture<'a, Result<BTreeMap<String, String>, String>> {
        Box::pin(self.helped(name, url, helper))
    }
}
