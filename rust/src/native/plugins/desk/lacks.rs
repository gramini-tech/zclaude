//! The programs that a plugin needs and nobody has installed here.

use super::super::Plugin;
use super::Desk;
use crate::native::{code, shell_env};

impl Desk {
    /// What is missing for the language servers of `plugin`, as a sentence after others.
    pub(super) fn lacks(&self, plugin: &Plugin) -> String {
        let all = code::programs(plugin).into_iter();
        let missing = all.filter(|name| shell_env::program(&self.env, name).is_none());
        let missing: Vec<String> = missing.map(|name| format!("`{name}`")).collect();
        if missing.is_empty() {
            return String::new();
        }
        format!(
            " It runs {}, which is not on this machine: install that first.",
            missing.join(" and ")
        )
    }
}
