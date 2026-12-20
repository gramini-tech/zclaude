//! The few questions a launch asks, as plain prompts on stderr and stdin.
//! Node's arrow-key menus and first-run wizard are not ported (listed in the
//! lane report): a numbered list does the job and works over any terminal.

use std::collections::BTreeMap;
use std::io::{BufRead as _, Write as _};

use crate::launch::profiles::Choice;

/// One line from stdin after `question`, trimmed; `None` at end of input.
fn ask(question: &str) -> Option<String> {
    let mut err = std::io::stderr();
    let _ = write!(err, "{question}");
    let _ = err.flush();
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_owned()),
    }
}

/// Which row an answer names: its number, or its profile name.
fn answer_to_id(answer: &str, rows: &[&Choice]) -> Option<String> {
    if let Ok(number) = answer.parse::<usize>() {
        return number
            .checked_sub(1)
            .and_then(|i| rows.get(i))
            .map(|c| c.id.clone());
    }
    rows.iter().find(|c| c.id == answer).map(|c| c.id.clone())
}

/// Ask which profile to launch. `busy` counts the sessions already running per
/// profile. An empty answer takes `default_id`; `None` when input ends.
#[must_use]
pub fn choose_profile(
    rows: &[&Choice],
    default_id: Option<&str>,
    busy: &BTreeMap<String, usize>,
) -> Option<String> {
    let mut err = std::io::stderr();
    let _ = writeln!(err, "Which profile?");
    for (index, row) in rows.iter().enumerate() {
        let running = busy
            .get(&row.id)
            .filter(|n| **n > 0)
            .map_or_else(String::new, |n| format!("  [{n} running]"));
        let _ = writeln!(
            err,
            "  {}) {:<12} {}{running}",
            index + 1,
            row.id,
            row.description
        );
    }
    let default = default_id.filter(|d| rows.iter().any(|r| r.id == *d));
    let hint = default.map_or_else(String::new, |d| format!(" (Enter for {d})"));
    loop {
        let answer = ask(&format!("Number or name{hint}: "))?;
        if answer.is_empty()
            && let Some(default) = default
        {
            return Some(default.to_owned());
        }
        if let Some(id) = answer_to_id(&answer, rows) {
            return Some(id);
        }
        let _ = writeln!(err, "Not one of the rows.");
    }
}

/// Ask whether to quit (the default) or launch anyway.
#[must_use]
pub fn quit_or_continue(question: &str) -> bool {
    let answer = ask(&format!(
        "{question} [Q]uit to edit the file / [c]ontinue anyway: "
    ));
    answer.is_some_and(|a| a.to_lowercase().starts_with('c'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::profiles::ChoiceKind;

    fn row(id: &str) -> Choice {
        Choice {
            id: id.to_owned(),
            description: String::new(),
            kind: ChoiceKind::DefaultLogin,
        }
    }

    #[test]
    fn an_answer_is_a_one_based_number_or_a_name() {
        let (a, b) = (row("auto"), row("work"));
        let rows = [&a, &b];
        assert_eq!(answer_to_id("2", &rows).as_deref(), Some("work"));
        assert_eq!(answer_to_id("auto", &rows).as_deref(), Some("auto"));
        assert_eq!(answer_to_id("0", &rows), None);
        assert_eq!(answer_to_id("3", &rows), None);
        assert_eq!(answer_to_id("nope", &rows), None);
    }
}
