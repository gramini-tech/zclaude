//! The tools of a session that has a role: those that the role names and no others.

use std::path::PathBuf;

use super::act::{Act, Kind};
use super::rules::{Rule, all};
use crate::native::boot::Places;
use crate::native::boot::form::Form;

/// The tool that asks the web and names no address.
const SEARCH: &str = "WebSearch";

/// What is added to a role's tools: whoever may search in files may read them.
const READ: &str = "Read";

#[derive(Default)]
pub struct Only {
    /// `None` where the session has all tools.
    tools: Option<Vec<Rule>>,
    without: Vec<Rule>,
    cwd: PathBuf,
}

impl Only {
    #[must_use]
    pub fn of(role: &Form, places: &Places) -> Self {
        let tools = role.tools.as_deref().map(|tools| {
            let searches = tools.iter().any(|tool| tool == "Grep" || tool == "Glob");
            let read = searches.then(|| Rule::read(READ, &places.root));
            all(tools, &places.root).into_iter().chain(read).collect()
        });
        Self {
            tools,
            without: all(&role.without, &places.root),
            cwd: places.cwd.clone(),
        }
    }

    /// Why the role does not do this, where it does not.
    #[must_use]
    pub fn refuses(&self, act: &Act) -> Option<String> {
        let fits = |rules: &[Rule], loosens| {
            let mut rules = rules.iter();
            rules.any(|rule| rule.fits(act, loosens, &self.cwd))
        };
        if fits(&self.without, false) {
            return Some(format!("the role of this session has no {}", act.tool));
        }
        let tools = self.tools.as_ref()?;
        // cdeck's own means, such as the list, reach nothing and are every role's.
        let is_free = act.tool != SEARCH && act.kind == Kind::Reach(String::new());
        if is_free || fits(tools, true) {
            return None;
        }
        let names: Vec<&str> = tools.iter().map(|rule| rule.text.as_str()).collect();
        Some(format!(
            "the role of this session has no {}, only {}",
            act.tool,
            names.join(", ")
        ))
    }
}
