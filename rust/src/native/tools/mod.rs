//! What the model can do. A tool is its name, the shape of its input, what a call may touch and
//! a function from input to blocks; the gate, the fence and the order in which calls run are all
//! worked out from what it may touch, so none of them has a list of tools.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use super::cancel::Cancel;
use crate::session::block::Block;
use crate::session::event::{RunEnd, Touched};
use crate::session::ids::PileId;
use crate::session::pile::Piles;

pub mod look;
pub mod shell;

pub trait Tool: Sync {
    fn name(&self) -> &'static str;
    /// For the model.
    fn about(&self) -> &'static str;
    /// The JSON schema of its input.
    fn input(&self) -> Value;
    /// What this call may touch.
    fn touch(&self, input: &Value) -> Touch;
    /// Do it. Blocking: it runs on a thread of its own.
    fn run(&self, input: &Value, cx: &Cx) -> Done;
}

/// The furthest that a call may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Touch {
    /// Reads this machine; runs beside other calls.
    Read,
    /// Reaches out to the network.
    Reach,
    Write,
    /// Runs a program.
    Run,
}

/// What a call works with.
pub struct Cx {
    pub cwd: PathBuf,
    pub piles: Piles,
    pub cancel: Cancel,
    pub jobs: Arc<shell::Jobs>,
}

/// How a call ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    pub how: RunEnd,
    pub shown: Vec<Block>,
    pub full: Option<PileId>,
    pub touched: Vec<Touched>,
}

impl Done {
    #[must_use]
    pub fn ok(shown: Vec<Block>) -> Self {
        Self {
            how: RunEnd::Ok,
            shown,
            full: None,
            touched: vec![],
        }
    }

    #[must_use]
    pub fn failed(why: impl Into<String>) -> Self {
        Self {
            how: RunEnd::Failed { exit: None },
            ..Self::ok(vec![Block::text(why)])
        }
    }
}

static ALL: [&dyn Tool; 2] = [&look::Look, &shell::Shell];

#[must_use]
pub fn all() -> &'static [&'static dyn Tool] {
    &ALL
}

#[must_use]
pub fn find(name: &str) -> Option<&'static dyn Tool> {
    ALL.iter().copied().find(|t| t.name() == name)
}

/// The definitions as a request carries them, in fixed order.
#[must_use]
pub fn definitions() -> Value {
    all()
        .iter()
        .map(|t| json!({ "name": t.name(), "description": t.about(), "input_schema": t.input() }))
        .collect()
}

/// A path as the model wrote it, from the session's folder; `~` is the person's home.
fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = path.trim();
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return home.join(rest);
    }
    cwd.join(path)
}

/// A path as it is shown: from the session's folder where it is inside it.
fn shown_path(cwd: &Path, path: &Path) -> String {
    let short = path.strip_prefix(cwd).unwrap_or(path);
    if short.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        short.display().to_string()
    }
}

/// The largest index up to `at` where `text` can be cut.
fn boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::*;

    /// A scratch folder with a session in it.
    pub fn cx() -> (tempfile::TempDir, Cx) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let cx = Cx {
            piles: Piles::of(&dir.path().join("session")),
            cancel: Cancel::default(),
            jobs: Arc::new(shell::Jobs::new(shell::Keeper::Here, Arc::default())),
            cwd,
        };
        (dir, cx)
    }
}
