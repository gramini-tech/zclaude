//! The plans whose program gave nothing: it is not installed on this machine, its login has ended,
//! or it broke off. For a while the router is told to name others, so that work goes on where any
//! account can serve it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::model::NoReply;

/// So long such a plan is left alone: long enough that not every request tries it again.
const LEFT_ALONE: Duration = Duration::from_mins(5);

/// Who was asked, and what came of it.
pub enum Asked<T> {
    Answered(T),
    /// The program of this plan.
    ByProgram(String, Result<T, NoReply>),
}

#[derive(Debug, Clone, Default)]
pub struct Silent(Arc<Mutex<BTreeMap<String, Instant>>>);

impl Silent {
    /// Those that are left alone now, as the router is told of them.
    #[must_use]
    pub fn named(&self) -> Option<String> {
        let mut since = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        since.retain(|_, at| at.elapsed() < LEFT_ALONE);
        let names: Vec<&str> = since.keys().map(String::as_str).collect();
        (!names.is_empty()).then(|| names.join(","))
    }

    /// Whether `plan` is one of them.
    #[must_use]
    pub fn has(&self, plan: &str) -> bool {
        let named = self.named();
        named.is_some_and(|names| names.split(',').any(|one| one == plan))
    }

    /// Whether another one is to be asked after what the program of `plan` came to. It is not
    /// where the router names a plan that it was told to leave out: it has no other.
    pub fn gives_way<T>(&self, plan: &str, told: &Result<T, NoReply>) -> bool {
        let Err(NoReply::Failed(fault)) = told else {
            return false;
        };
        if self.has(plan) {
            return false;
        }
        tracing::warn!(plan, %fault, "a plan's program gave nothing: others are asked for a while");
        let mut since = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        since.insert(plan.to_owned(), Instant::now());
        true
    }
}
