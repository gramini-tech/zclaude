//! The files that open an account, the router or the fleet: neither a tool nor a command reads one.

use std::path::{Path, PathBuf};

use crate::model::paths::Home;
use crate::native::boot::Places;
use crate::native::gate::act::real;

/// A login of Claude Code, wherever its folder is.
pub const LOGIN: &str = ".credentials.json";

/// Ours, and the one in the folder of the person's settings.
pub(super) fn all(home: &Home, places: &Places) -> Vec<PathBuf> {
    let mut all = ours(home);
    all.push(places.config.join(LOGIN));
    all
}

/// Whether a login or a key lies at `path`: it goes to nobody.
#[must_use]
pub fn is_a_login(home: &Home, path: &Path) -> bool {
    let path = real(path);
    path.ends_with(LOGIN) || ours(home).iter().any(|at| path.starts_with(real(at)))
}

/// Where cdeck and Claude Code keep logins and keys, and what opens the router.
fn ours(home: &Home) -> Vec<PathBuf> {
    let root = home.root();
    let mut all = vec![
        root.join("launch.env"),
        home.router_dir().join("token"),
        home.router_dir().join("state.json"),
        home.keys(),
        home.fleet(),
    ];
    let profiles = std::fs::read_dir(root.join("profiles"));
    for entry in profiles.into_iter().flatten().flatten() {
        let folder = entry.path();
        for inner in [folder.join("home"), folder] {
            all.push(inner.join(LOGIN));
        }
    }
    all
}
