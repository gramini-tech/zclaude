//! Google's Gemini API as a model driver (`generativelanguage.googleapis.com`), for the
//! research role: Anthropic Messages in, Gemini `generateContent` out through the translator in
//! `providers::translate::gemini`, a pasted or environment API key, no refresh.
//!
//! What is particular to Google:
//! - **Identity is the GCP project.** Keys of one project share their limits, so they are one
//!   account (`google:<project>`); a key alone does not name its project, so the owner states
//!   it at `account add`.
//! - **Windows are counted** from the router's ledger against limits the owner declares
//!   (`providers::counted`), since Google exposes no usage source, and priced from a small table
//!   (`prices`) for credits and metered budgets.
//! - **The data rule** (`rule`): a free key takes no repository content.
//! - **At most one retry** per account (`verdict`).
//!
//! The key goes in the `x-goog-api-key` header and nowhere else; no live request is made by
//! anything here but `catalog`, which the cataloguer's thread calls.

mod catalog;
pub mod prices;
mod request;
pub mod rule;
pub mod signatures;
pub mod verdict;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use serde_json::Value;

pub use rule::carries_repository;

use super::limits::{Limits, Plan};
use super::translate::gemini::{Gemini, MemorySignatures};
use super::{
    Access, AuthKind, AuthScheme, Billing, Caps, Driver, HeaderPolicy, Isolation, ModelEntry,
    Outbound, ProviderId, Question, Refresher, Reply, SignIn, Thinking, Translator, Unsupported,
    Upstream, Verdict,
};
use crate::model::env::Env;
use crate::model::paths::Home;

/// Where the Gemini API is, absent an override.
pub const API_BASE: &str = "https://generativelanguage.googleapis.com";
/// The header that carries the key.
pub const KEY_HEADER: &str = "x-goog-api-key";
/// The environment variable the key is read from at sign-in.
pub const KEY_ENV: &str = "GEMINI_API_KEY";

/// What is asked for beside the key: the project it belongs to.
pub const PROJECT: &str = "project";

static AUTH: [AuthScheme; 1] = [AuthScheme {
    kind: AuthKind::ApiKey,
    sign_in: &[SignIn::PasteKey, SignIn::EnvKey(KEY_ENV)],
    isolation: Isolation::PerProcessEnv,
    refresher: Refresher::Nobody,
    syncs: true,
    enabled: true,
}];

/// The identity of a Google account: its project, spelled once.
#[must_use]
pub fn identity(project: &str) -> String {
    format!("google:{}", project.trim())
}

/// Whether text is a GCP project id (6 to 30 lowercase letters, digits and hyphens, beginning
/// with a letter and not ending in a hyphen) or a project number.
#[must_use]
pub fn is_project(text: &str) -> bool {
    let text = text.trim();
    if !text.is_empty() && text.len() <= 20 && text.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    (6..=30).contains(&text.len())
        && text.starts_with(|c: char| c.is_ascii_lowercase())
        && !text.ends_with('-')
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub struct Google {
    /// Where signatures are kept; `None` reads the process's cdeck home on first use.
    home: Option<PathBuf>,
    translator: OnceLock<Gemini>,
}

impl Google {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            home: None,
            translator: OnceLock::new(),
        }
    }

    /// A driver whose signature store lives under this cdeck home.
    #[must_use]
    pub const fn at_home(home: PathBuf) -> Self {
        Self {
            home: Some(home),
            translator: OnceLock::new(),
        }
    }

    fn gemini(&self) -> &Gemini {
        self.translator.get_or_init(|| {
            let home = self.home.clone().or_else(|| {
                Home::from_env(&Env::process())
                    .ok()
                    .map(|home| home.root().to_path_buf())
            });
            match home {
                Some(home) => Gemini::new(Arc::new(signatures::DiskSignatures::under(&home))),
                // No home to write to: signatures last as long as the process, and a lost one
                // is replaced by Google's documented dummy.
                None => Gemini::new(Arc::new(MemorySignatures::new())),
            }
        })
    }
}

impl Default for Google {
    fn default() -> Self {
        Self::new()
    }
}

impl Driver for Google {
    fn id(&self) -> ProviderId {
        ProviderId::Google
    }

    fn auth(&self) -> &'static [AuthScheme] {
        &AUTH
    }

    fn asks(&self) -> Vec<Question> {
        vec![Question {
            name: PROJECT.to_owned(),
            default: None,
            environment: Vec::new(),
        }]
    }

    fn keys_page(&self) -> Option<&'static str> {
        Some("https://aistudio.google.com/apikey")
    }

    fn label(&self) -> &'static str {
        "Google Gemini"
    }

    fn describe(&self) -> (&'static str, &'static str) {
        (
            "A Google Gemini API key",
            "Gemini through the Gemini API for research work, under limits you declare; a free key takes no repository content",
        )
    }

    /// Claude Code's identity headers mean nothing to Google and only fingerprint the client.
    fn header_policy(&self) -> HeaderPolicy {
        HeaderPolicy::Allow(&["content-type", "accept"])
    }

    fn prepare(&self, out: &Outbound<'_>) -> Result<Upstream, Unsupported> {
        request::prepare(self.header_policy(), self.gemini(), out)
    }

    fn translator(&self) -> Option<&dyn Translator> {
        Some(self.gemini())
    }

    fn classify(&self, reply: &Reply<'_>) -> Verdict {
        verdict::classify(reply)
    }

    /// From the profile's declared `limits`; a declaration that is absent or incomplete is Free.
    fn billing(&self, declared: &Value) -> Billing {
        Limits::from_declared(declared, Plan::Free).billing()
    }

    fn takes_code(&self, billing: &Billing, _is_own: bool) -> bool {
        rule::takes_code(billing)
    }

    fn caps(&self, model: &ModelEntry) -> Caps {
        Caps {
            messages_native: false,
            tools: true,
            // Replies carry no thinking: a thought part gives the client nothing, and a
            // foreign thinking block must never reach Claude Code.
            thinking: Thinking::None,
            cache_control: false,
            images: true,
            context_window: model.context_window,
            max_output: model.max_output,
        }
    }

    fn catalog(&self, at: &Access) -> Result<Vec<ModelEntry>, String> {
        catalog::list(at.endpoint.as_deref().unwrap_or(API_BASE), &at.credential)
    }

    fn plan(&self, billing: &Billing) -> Option<&'static str> {
        match billing {
            Billing::Free => Some("Gemini API (free tier)"),
            Billing::Metered { .. } => Some("Gemini API (pay as you go)"),
            Billing::Credits { .. } => Some("Google AI plan credits"),
            _ => None,
        }
    }
}
