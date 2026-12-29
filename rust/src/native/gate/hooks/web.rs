//! A hook that is an address: it is sent the moment, and its answer counts as what a command prints.

use std::ffi::OsString;
use std::sync::LazyLock;
use std::time::Duration;

use regex::{Captures, Regex};

use super::run::{Came, Run};
use super::way::Address;
use crate::native::shell_env;

/// What the settings allow all of them.
#[derive(Debug, Clone, Default)]
pub(super) struct Bounds {
    /// Addresses with `*` for anything; all where there is no list.
    pub urls: Option<Vec<String>>,
    /// Variables that headers may name.
    pub vars: Option<Vec<String>>,
}

/// Whether the address is among those that the settings allow, where they have a list.
fn is_allowed(url: &str, urls: Option<&Vec<String>>) -> bool {
    let is_like = |pattern: &String| {
        let parts: Vec<String> = pattern.split('*').map(regex::escape).collect();
        let like = Regex::new(&format!("^{}$", parts.join(".*")));
        like.is_ok_and(|like| like.is_match(url))
    };
    urls.is_none_or(|urls| urls.iter().any(is_like))
}

pub(super) async fn sent(to: &Address, run: &Run) -> Came {
    let bounds = &run.place.bounds;
    if !is_allowed(&to.url, bounds.urls.as_ref()) {
        let why = "`allowedHttpHookUrls` in the settings does not have this address";
        return Came::Failed(why.to_owned());
    }
    let env = shell_env::wait(&run.place.env).await;
    let env = env.map_or(&[][..], Vec::as_slice);
    let may_name = |var: &&String| bounds.vars.as_ref().is_none_or(|vars| vars.contains(var));
    let vars: Vec<&String> = to.vars.iter().filter(may_name).collect();
    let headers = to.headers.iter();
    let headers = headers.map(|(name, value)| (name.clone(), filled(value, &vars, env)));
    let sent = run.cx.net.post(&to.url, headers.collect(), &run.input);
    match sent.await {
        Ok((status, body)) if (200..300).contains(&status) => Came::Said(body),
        Ok((status, _)) => Came::Failed(format!("it answered {status}")),
        Err(why) => Came::Failed(why),
    }
}

/// The longest that the way out itself waits; the hook's own limit is what counts.
pub const LONGEST: Duration = Duration::from_hours(1);

/// `text` with the variables that it names and may name; the others are empty.
fn filled(text: &str, vars: &[&String], env: &[(OsString, OsString)]) -> String {
    static NAMED: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"\$(?:\{(\w+)\}|(\w+))").ok());
    let value = |found: &Captures<'_>| {
        let name = found.get(1).or_else(|| found.get(2))?.as_str();
        vars.iter().find(|var| **var == name)?;
        let (_, value) = env.iter().find(|(known, _)| known == name)?;
        Some(value.to_string_lossy().into_owned())
    };
    let named = NAMED.as_ref();
    named.map_or_else(
        || text.to_owned(),
        |named| {
            let filled = named.replace_all(text, |found: &Captures<'_>| {
                value(found).unwrap_or_default()
            });
            filled.into_owned()
        },
    )
}
