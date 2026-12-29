//! The programs that a plugin needs and nobody has installed here.

use super::super::Plugin;
use super::Desk;
use crate::native::{code, shell_env};

impl Desk {
    /// What is missing for the language servers of `plugin`, as a sentence after others.
    pub(super) fn lacks(&self, plugin: &Plugin) -> String {
        let all = code::programs(plugin);
        let first: Vec<&str> = all.iter().filter_map(|name| code::first(name)).collect();
        let first = match &*first {
            [] => String::new(),
            all => format!(" It needs what `{}` installs.", all.join("` and `")),
        };
        let is_missing = |name: &&String| shell_env::program(&self.env, name).is_none();
        let missing = all.iter().filter(is_missing);
        let missing: Vec<String> = missing.map(|name| format!("`{name}`")).collect();
        if missing.is_empty() {
            return first;
        }
        format!(
            " It runs {}, which is not on this machine: install that first.{first}",
            missing.join(" and ")
        )
    }
}
