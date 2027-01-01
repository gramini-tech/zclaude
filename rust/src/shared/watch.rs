//! That a shared file was edited here. Claude Code writes its transcripts beside them every few
//! seconds, which nobody is woken for.

use std::path::Path;

use notify::event::{EventKind, ModifyKind};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher as _};

use super::place::Place;
use super::which::concerns;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::spelling::resolved;

/// Windows says of a folder that it changed whenever something in it did, which it tells by itself
/// as well.
fn is_only_around(path: &Path, kind: EventKind) -> bool {
    let is_changed = matches!(
        kind,
        EventKind::Modify(ModifyKind::Any | ModifyKind::Data(_) | ModifyKind::Metadata(_))
    );
    cfg!(windows) && is_changed && path.is_dir()
}

fn is_about_a_shared_file(root: &Path, place: &Place, event: &Event) -> bool {
    event.paths.iter().any(|path| {
        let below = path.strip_prefix(root).ok().and_then(Path::to_str);
        let name = below.map(|below| place.home.name_everywhere(&below.replace('\\', "/")));
        name.is_some_and(|name| concerns(&name)) && !is_only_around(path, event.kind)
    })
}

/// Call `edited` after each change of a shared file, for as long as what this returns is held.
/// `None`: this system tells nothing, or there is no Claude Code here yet.
#[must_use]
pub fn watch(
    home: &Home,
    env: &Env,
    edited: impl Fn() + Send + 'static,
) -> Option<RecommendedWatcher> {
    let place = Place::of(home, env);
    let root = resolved(&place.root);
    if !root.is_dir() {
        return None;
    }
    let below = root.clone();
    let told = move |event: notify::Result<Event>| {
        if event.is_ok_and(|event| is_about_a_shared_file(&below, &place, &event)) {
            edited();
        }
    };
    let mut watcher = notify::recommended_watcher(told).ok()?;
    watcher.watch(&root, RecursiveMode::Recursive).ok()?;
    Some(watcher)
}
