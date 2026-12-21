//! `OpenAI`'s Codex as a reference harness. Codex has no ACP server of its own; the reference is
//! the `codex-acp` adapter (an ACP server in front of Codex), `CODEX_HOME` isolating a login.
//! Off until there is an account and its terms are checked. None of its command lines has been
//! run.

use std::path::Path;

use super::{Command, Harness, HarnessId, HarnessLogin, models_over_acp};
use crate::model::tiers::Tiers;
use crate::providers::{Isolation, ModelEntry, Window};

/// The variable that moves Codex's config and credential.
pub const CONFIG_ROOT_ENV: &str = "CODEX_HOME";

#[derive(Debug, Clone)]
pub struct Codex {
    tiers: Tiers,
}

impl Codex {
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

impl Harness for Codex {
    fn id(&self) -> HarnessId {
        HarnessId::Codex
    }

    fn isolation(&self) -> Isolation {
        Isolation::PerDir {
            env: CONFIG_ROOT_ENV,
        }
    }

    fn command(&self, login: &HarnessLogin, _cwd: &Path) -> Command {
        Command {
            program: "codex-acp".to_owned(),
            args: Vec::new(),
            env: Self::env(&login.root),
            over_ssh: None,
        }
    }

    fn sign_in(&self, root: &Path) -> Command {
        Command {
            program: "codex".to_owned(),
            args: vec!["login".to_owned()],
            env: Self::env(root),
            over_ssh: None,
        }
    }

    fn usage(&self, _login: &HarnessLogin) -> Result<Vec<Window>, String> {
        Err("codex has no usage source wired".to_owned())
    }

    fn models(&self, login: &HarnessLogin) -> Result<Vec<ModelEntry>, String> {
        models_over_acp(self, &self.tiers, login)
    }

    fn enabled(&self) -> bool {
        false
    }
}
