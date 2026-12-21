//! Harnesses: providers that run a whole task in their own agent loop, beside the
//! [`super::Driver`]s that serve one model call.
//!
//! The first is Google's `agy` over the Agent Client Protocol (`agy acp`), on the owner's
//! own Pro/Ultra logins. Antigravity's terms (section 6) permit the unmodified harness
//! "with a third-party user interface (e.g., via agent client protocol)" and "as a tool or
//! subagent from another harness". They forbid using its OAuth tokens in third-party
//! software, a raw model proxy for an external agent loop, and pooling entitlements across
//! users. So a harness is handed a whole task (a research subagent's prompt), runs its own
//! loop with its own tools under the role's permission policy, and returns the answer;
//! zclaude never reads its credential and never relays Claude Code's model calls through it.
//!
//! Each login runs in its own environment ([`super::Isolation`]), hosted by zclaude in a pty
//! for sign-in (the URL to the console, the code back into its terminal), exactly as zclaude
//! holds several Claude logins.

pub mod acp;
pub mod antigravity;
pub mod codex;
#[cfg(test)]
pub(crate) mod fake_acp;
pub mod grok_build;

use std::path::PathBuf;

use super::{Isolation, ModelEntry, Window};
use crate::model::tiers::Tiers;

/// Which harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HarnessId {
    /// Google Antigravity's CLI, `agy acp`.
    Antigravity,
    /// `xAI`'s Grok Build, `grok agent stdio` (reference: no account yet).
    GrokBuild,
    /// `OpenAI`'s Codex CLI (reference: no account yet).
    Codex,
}

impl HarnessId {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Antigravity => "antigravity",
            Self::GrokBuild => "grok-build",
            Self::Codex => "codex",
        }
    }
}

/// One signed-in login of a harness on one machine.
#[derive(Debug, Clone, PartialEq)]
pub struct HarnessLogin {
    /// The profile that holds it.
    pub profile: String,
    /// The machine whose environment holds the login (a task for it runs there).
    pub machine: String,
    /// The login's own config root (its isolated environment), on that machine.
    pub root: PathBuf,
    pub account_label: Option<String>,
    pub plan: Option<String>,
    pub windows: Vec<Window>,
}

/// What a task may do. Answered for every permission request the harness raises; the
/// harness's own rules still apply on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // four independent permissions, each answered on its own
pub struct Policy {
    pub read: bool,
    pub search_web: bool,
    pub write: bool,
    pub shell: bool,
}

impl Policy {
    /// The research role: read and search, never write or run.
    pub const RESEARCH: Self = Self {
        read: true,
        search_web: true,
        write: false,
        shell: false,
    };
}

/// A task handed to a harness.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub prompt: String,
    pub cwd: PathBuf,
    /// The model to ask for, chosen by tier from the login's list; `None`: its default.
    pub model: Option<String>,
    pub policy: Policy,
    /// A previous session to continue (a follow-up to the same subagent).
    pub resume: Option<String>,
}

/// What a running task reports.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskUpdate {
    /// The harness's session id, as soon as it has one (kept to resume a follow-up).
    Session(String),
    Text(String),
    Tool {
        name: String,
        status: String,
    },
    Permission {
        tool: String,
        granted: bool,
    },
    Done {
        text: String,
    },
    Failed(String),
}

/// How to start a harness for one login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    /// Set on top of the inherited environment (the login's isolation).
    pub env: Vec<(String, String)>,
    /// Run on another of the owner's machines, over its existing ssh link.
    pub over_ssh: Option<String>,
}

/// One harness.
pub trait Harness: Send + Sync {
    fn id(&self) -> HarnessId;

    fn isolation(&self) -> Isolation;

    /// The command that serves ACP for a login and a working directory.
    fn command(&self, login: &HarnessLogin, cwd: &std::path::Path) -> Command;

    /// The command that signs a login in, run in a pty hosted by zclaude.
    fn sign_in(&self, root: &std::path::Path) -> Command;

    /// The login's windows (blocking; the poller's thread).
    ///
    /// # Errors
    ///
    /// Its usage could not be read.
    fn usage(&self, login: &HarnessLogin) -> Result<Vec<Window>, String>;

    /// The models the login offers, tiers from the table.
    ///
    /// # Errors
    ///
    /// They could not be listed.
    fn models(&self, login: &HarnessLogin) -> Result<Vec<ModelEntry>, String>;

    /// Whether this harness is in use (reference harnesses are off until an account and
    /// their terms are checked).
    fn enabled(&self) -> bool;
}

/// The catalogue entries of an ACP agent's session models, tiers from the table.
#[must_use]
pub fn catalogue(tiers: &Tiers, models: &[acp::AcpModel]) -> Vec<ModelEntry> {
    models
        .iter()
        .map(|m| ModelEntry {
            id: m.id.clone(),
            label: m.name.clone(),
            tier: tiers.of(&m.id),
            context_window: None,
            max_output: None,
            released_at: None,
        })
        .collect()
}

/// The models a harness's agent offers a login (blocking): start its ACP command, open a
/// session, read the list. The one implementation every harness's `models` uses.
///
/// # Errors
///
/// The agent could not be started or asked, or needs a sign-in.
pub fn models_over_acp(
    harness: &dyn Harness,
    tiers: &Tiers,
    login: &HarnessLogin,
) -> Result<Vec<ModelEntry>, String> {
    let models = acp::list_models(&harness.command(login, &login.root), &login.root)?;
    Ok(catalogue(tiers, &models))
}
