//! xAI's Grok Build as a reference harness: `grok agent stdio` serves ACP, `GROK_HOME` isolates a
//! login. Off (`enabled()` is false) until there is an account and its terms are checked; it
//! exists so the ACP client is validated against a second, independent server shape and so the
//! contract has two implementors. None of its command lines has been run.

use std::path::Path;

use super::{Command, Harness, HarnessId, HarnessLogin, models_over_acp};
use crate::model::tiers::Tiers;
use crate::providers::{Isolation, ModelEntry, Window};

/// The variable that moves Grok's config and credential.
pub const CONFIG_ROOT_ENV: &str = "GROK_HOME";

#[derive(Debug, Clone)]
pub struct GrokBuild {
    tiers: Tiers,
}

impl GrokBuild {
    #[must_use]
    pub fn new(tiers: Tiers) -> Self {
        Self { tiers }
    }

    fn env(root: &Path) -> Vec<(String, String)> {
        vec![(
            CONFIG_ROOT_ENV.to_owned(),
            root.to_string_lossy().into_owned(),
        )]
    }
}

impl Harness for GrokBuild {
    fn id(&self) -> HarnessId {
        HarnessId::GrokBuild
    }

    fn isolation(&self) -> Isolation {
        Isolation::PerDir {
            env: CONFIG_ROOT_ENV,
        }
    }

    fn command(&self, login: &HarnessLogin, _cwd: &Path) -> Command {
        Command {
            program: "grok".to_owned(),
            args: vec!["agent".to_owned(), "stdio".to_owned()],
            env: Self::env(&login.root),
            over_ssh: None,
        }
    }

    fn sign_in(&self, root: &Path) -> Command {
        Command {
            program: "grok".to_owned(),
            args: vec!["login".to_owned()],
            env: Self::env(root),
            over_ssh: None,
        }
    }

    fn usage(&self, _login: &HarnessLogin) -> Result<Vec<Window>, String> {
        Err("grok build has no usage source wired".to_owned())
    }

    fn models(&self, login: &HarnessLogin) -> Result<Vec<ModelEntry>, String> {
        models_over_acp(self, &self.tiers, login)
    }

    fn enabled(&self) -> bool {
        false
    }
}
