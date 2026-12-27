//! What earlier sessions left for this one: the handover that a project keeps in `tmp/`, and what
//! was over its ceiling when its disk use was measured last.

use std::path::Path;
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use serde_json::json;

use super::{Here, tell};
use crate::native::gate::hooks::START;
use crate::native::opinion::builtin;
use crate::native::wake::{now_ms, span};
use crate::session::event::Body;

pub(super) const KEY: &str = "handed";
/// Whoever runs this guard of the kit has both told by it.
const GUARD: &str = "session_handover.py";
/// As much of a handover is told.
const SHOWN: usize = 12_000;
const DAY_MS: u64 = 24 * 3600 * 1000;
/// A measurement older than this says nothing of today.
const FRESH_MS: u64 = 7 * DAY_MS;
/// As many places over their ceiling are named.
const NAMED: usize = 10;

/// Told once a window, also where there is nothing: what the session writes there later is its own.
pub(super) fn handed(here: &Here<'_>, is_told: bool) -> Option<Body> {
    let is_child = here.cx.journal.opened().parent.is_some();
    if is_told || is_child || here.cx.gate.laws().hooks.run_a(GUARD, START) {
        return None;
    }
    let places = &here.boot.places;
    let handover = handover(&places.root);
    let (says, quoted) = handover.map_or_else(Default::default, |(says, text)| (says, Some(text)));
    let space = space(&places.root, &places.home.join(builtin::FOLDER));
    let said: Vec<String> = [says, space]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    Some(tell(KEY, json!(true), said.join("\n\n"), quoted))
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

fn handover(root: &Path) -> Option<(String, String)> {
    const FILE: &str = "tmp/HANDOVER.md";
    let path = root.join(FILE);
    let written = path.metadata().and_then(|m| m.modified()).ok()?;
    let age = SystemTime::now()
        .duration_since(written)
        .unwrap_or_default();
    let mut text = std::fs::read_to_string(path).ok()?;
    if text.len() > SHOWN {
        text.truncate(text.floor_char_boundary(SHOWN));
        text.push_str("\n[cut here: read the file for the rest]");
    }
    let age = span(millis(age));
    let says = format!(
        "{FILE} was written {age} ago by an earlier session. Each line is a claim: check it against the tree, git and the running systems before you act on it, and correct the file where it does not hold."
    );
    Some((says, text))
}

/// What `gates/space.py` of the kit found when it ran last.
#[derive(Deserialize)]
struct Measured {
    /// In seconds.
    at: f64,
    over: Vec<String>,
}

/// Empty for a project that keeps no ceilings, and where everything is below them.
fn space(root: &Path, pack: &Path) -> String {
    if !root.join(".cdeck/space.toml").is_file() {
        return String::new();
    }
    let measure = pack.join("ai-rules/gates/space.py");
    let how = format!(
        "`python3 {}` measures it, and with `--reap` removes what a build makes again",
        measure.display()
    );
    let last = std::fs::read(root.join("tmp/space.json")).ok();
    let last = last.and_then(|bytes| serde_json::from_slice::<Measured>(&bytes).ok());
    let Some(last) = last else {
        return format!("Nobody has measured what this project holds on the disk: {how}.");
    };
    let at = Duration::try_from_secs_f64(last.at).unwrap_or_default();
    let age_ms = now_ms().saturating_sub(millis(at));
    if age_ms > FRESH_MS {
        return format!(
            "What this project holds on the disk was measured {} ago: {how}.",
            span(age_ms)
        );
    }
    if last.over.is_empty() {
        return String::new();
    }
    let over: Vec<&str> = last.over.iter().take(NAMED).map(String::as_str).collect();
    format!(
        "Over the ceiling in .cdeck/space.toml, {} ago ({how}):\n- {}",
        span(age_ms),
        over.join("\n- ")
    )
}
