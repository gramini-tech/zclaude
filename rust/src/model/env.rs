//! The environment cdeck reads, as a value: the process's own, or a fixed set
//! in tests, so nothing below reads `std::env` behind the caller's back.

use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct Env {
    vars: BTreeMap<String, String>,
}

/// A variable's name as cdeck looks it up. Windows names are case-insensitive and arrive as
/// the system spelled them (`Path`, `ComSpec`); every lookup here asks for the upper-case name
/// (`PATH`), so on Windows they are kept upper-case. Elsewhere a name is case-sensitive and kept.
fn spelled(name: String, windows: bool) -> String {
    if windows {
        name.to_ascii_uppercase()
    } else {
        name
    }
}

impl Env {
    /// The program called `name` in one of the `PATH` folders (`.exe` too on Windows).
    #[must_use]
    pub fn program(&self, name: &str) -> Option<PathBuf> {
        std::env::split_paths(self.get("PATH").unwrap_or_default())
            .flat_map(|dir| [dir.join(name), dir.join(format!("{name}.exe"))])
            .find(|candidate| candidate.is_file())
    }

    /// The running process's environment (variables that are not UTF-8 are left out).
    #[must_use]
    pub fn process() -> Self {
        Self::respelled(
            std::env::vars_os()
                .filter_map(|(k, v)| {
                    let name = spelled(k.into_string().ok()?, cfg!(windows));
                    Some((name, v.into_string().ok()?))
                })
                .collect(),
        )
    }

    /// A session the old version opened has its variables under the old name; one that is set
    /// under the new name too keeps that value.
    pub(crate) fn respelled(mut vars: BTreeMap<String, String>) -> Self {
        let old: Vec<(String, String)> = vars
            .iter()
            .filter_map(|(k, v)| Some((crate::former::variable(k)?, v.clone())))
            .collect();
        for (name, value) in old {
            vars.entry(name).or_insert(value);
        }
        Self { vars }
    }

    #[must_use]
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self {
            vars: pairs
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        }
    }

    /// Z.ai's API base: `CDECK_BASE_URL`, else Z.ai's own, without trailing
    /// slashes (Node's `zaiConfig`). Every Z.ai URL is built on it.
    #[must_use]
    pub fn zai_api_base(&self) -> String {
        self.pick("CDECK_BASE_URL")
            .unwrap_or("https://api.z.ai")
            .trim_end_matches('/')
            .to_owned()
    }

    /// The same environment with `name` set to `value`.
    #[must_use]
    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.vars.insert(name.to_owned(), value.to_owned());
        self
    }

    /// Every variable, by name.
    pub fn vars(&self) -> impl Iterator<Item = (&str, &str)> {
        self.vars.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// The value trimmed, or `None` when unset or blank (Node's `pick`, config.js:57-60).
    #[must_use]
    pub fn pick(&self, name: &str) -> Option<&str> {
        self.get(name).map(str::trim).filter(|v| !v.is_empty())
    }

    /// A yes-flag: `1`, `true`, `yes` or `on`, any case, after trimming (config.js:103-106).
    #[must_use]
    pub fn flag(&self, name: &str) -> bool {
        self.get(name).map(str::trim).is_some_and(|v| {
            ["1", "true", "yes", "on"]
                .iter()
                .any(|yes| v.eq_ignore_ascii_case(yes))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_names_are_looked_up_in_upper_case_and_others_are_kept() {
        // 21 Dec 2026, lt2: Windows reported `Path`, every lookup asked for `PATH`, and the shim
        // check and exec's search for the real claude saw no PATH at all.
        assert_eq!(spelled("Path".to_owned(), true), "PATH");
        assert_eq!(spelled("ComSpec".to_owned(), true), "COMSPEC");
        assert_eq!(spelled("Path".to_owned(), false), "Path");
    }

    #[test]
    fn zais_base_comes_from_the_environment_and_loses_its_slashes() {
        assert_eq!(Env::default().zai_api_base(), "https://api.z.ai");
        let set = Env::from_pairs([("CDECK_BASE_URL", " http://z.test:8080// ")]);
        assert_eq!(set.zai_api_base(), "http://z.test:8080");
    }
}
