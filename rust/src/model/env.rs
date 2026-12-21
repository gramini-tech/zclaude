//! The environment zclaude reads, as a value: the process's own, or a fixed set
//! in tests, so nothing below reads `std::env` behind the caller's back.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct Env {
    vars: BTreeMap<String, String>,
}

impl Env {
    /// The running process's environment (variables that are not UTF-8 are left out).
    #[must_use]
    pub fn process() -> Self {
        Self {
            vars: std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
        }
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

    /// Z.ai's API base: `ZCLAUDE_BASE_URL`, else Z.ai's own, without trailing
    /// slashes (Node's `zaiConfig`). Every Z.ai URL is built on it.
    #[must_use]
    pub fn zai_api_base(&self) -> String {
        self.pick("ZCLAUDE_BASE_URL")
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
    fn zais_base_comes_from_the_environment_and_loses_its_slashes() {
        assert_eq!(Env::default().zai_api_base(), "https://api.z.ai");
        let set = Env::from_pairs([("ZCLAUDE_BASE_URL", " http://z.test:8080// ")]);
        assert_eq!(set.zai_api_base(), "http://z.test:8080");
    }
}
