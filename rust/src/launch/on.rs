//! What a launch runs on: what this command says, else what the account is set to, else the
//! program with a window of its own where it is installed and can sign in, else ours.

use crate::harness::{self, Harness, Place};
use crate::launch::profiles::Choice;
use crate::model::cli::{CliError, exit};
use crate::model::env::Env;

/// What a launch comes to.
pub enum On {
    /// The program that paints the terminal itself.
    Window,
    /// A session of ours, on this harness; the words say why it is not the usual one.
    Ours(&'static dyn Harness, Option<&'static str>),
}

/// What of the words after the account is ours: `--on` and `--tier`, anywhere before a `--`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Said {
    pub on: Option<String>,
    pub tier: Option<String>,
    pub rest: Vec<String>,
}

pub fn said(words: &[String]) -> Result<Said, CliError> {
    let mut said = Said::default();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let (name, inline) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (word.as_str(), None),
        };
        let into = match name {
            "--on" => &mut said.on,
            "--tier" => &mut said.tier,
            "--" => {
                said.rest.push(word.clone());
                said.rest.extend(words.cloned());
                break;
            }
            _ => {
                said.rest.push(word.clone());
                continue;
            }
        };
        let value = inline.or_else(|| words.next().cloned());
        *into = Some(
            value
                .filter(|v| !v.is_empty())
                .ok_or_else(|| CliError::usage(format!("{name} needs a value.")))?,
        );
    }
    Ok(said)
}

/// The harness of that name.
pub fn named(id: &str) -> Result<&'static dyn Harness, CliError> {
    harness::find(id).ok_or_else(|| {
        let all: Vec<&str> = harness::all().iter().map(|h| h.id()).collect();
        CliError::usage(format!("There is no harness \"{id}\"."))
            .with_hint(format!("There are {}.", all.join(", ")))
    })
}

/// What `profile` starts on. `asked` is what this command names; `installed` is whether the
/// program with a window is on this machine.
pub fn choose(
    asked: Option<&'static dyn Harness>,
    profile: &Choice,
    installed: bool,
) -> Result<On, CliError> {
    let wanted = match (asked, profile.harness.as_deref()) {
        (Some(asked), _) => Some(asked),
        (None, Some(set)) => Some(named(set)?),
        (None, None) => None,
    };
    let own = |why| named(harness::DEFAULT).map(|ours| On::Ours(ours, why));
    match wanted {
        Some(one) if !one.has_window() => Ok(On::Ours(one, None)),
        Some(one) if !profile.has_login() => Err(CliError::usage(format!(
            "{} cannot sign in with \"{}\": it serves models and holds no login for a program.",
            one.id(),
            profile.id
        ))
        .with_hint(format!(
            "Leave out --on: its sessions run on {}.",
            harness::DEFAULT
        ))),
        Some(_) => Ok(On::Window),
        None if !profile.has_login() => own(None),
        None if installed => Ok(On::Window),
        None => own(Some(
            "The `claude` command is not on this machine, so this runs on cdeck's own harness.",
        )),
    }
}

/// The first prompt among what was typed after the account. Anything else was meant for the
/// program with a window: it is refused and never passed for a prompt.
pub fn prompt(rest: &[String]) -> Result<Option<String>, CliError> {
    match rest {
        [] => Ok(None),
        [one] if !one.starts_with('-') && one.trim().contains(char::is_whitespace) => {
            Ok(Some(one.clone()))
        }
        [first, ..] => {
            let window = harness::all().iter().find(|h| h.has_window());
            Err(CliError::usage(format!(
                "\"{first}\" is not something this session can be started with."
            ))
            .with_hint(format!(
                "A first prompt goes in quotes, as one argument. For a command or an option of another program: --on {}.",
                window.map_or(harness::DEFAULT, |h| h.id())
            )))
        }
    }
}

/// Whether it can start here, before a session is opened on it.
pub fn check_ready(one: &dyn Harness, env: &Env) -> Result<(), CliError> {
    one.ready(Place::Terminal, env)
        .map(|_| ())
        .map_err(|fault| {
            let error = CliError::new(exit::NO_CLAUDE, fault.what);
            if fault.next.is_empty() {
                error
            } else {
                error.with_hint(fault.next)
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::profiles::ChoiceKind;

    fn words(all: &[&str]) -> Vec<String> {
        all.iter().map(|w| (*w).to_owned()).collect()
    }

    fn account(kind: ChoiceKind, harness: Option<&str>) -> Choice {
        Choice {
            id: "work".to_owned(),
            description: String::new(),
            kind,
            harness: harness.map(str::to_owned),
        }
    }

    fn served() -> ChoiceKind {
        ChoiceKind::Served {
            key: "local:work".to_owned(),
        }
    }

    fn at(asked: Option<&str>, profile: &Choice, installed: bool) -> Result<String, CliError> {
        let asked = asked.map(|id| named(id).unwrap());
        choose(asked, profile, installed).map(|on| match on {
            On::Window => "window".to_owned(),
            On::Ours(one, why) => format!("{}{}", one.id(), why.map_or("", |_| ", said why")),
        })
    }

    #[test]
    fn what_is_said_goes_before_what_is_set_and_that_before_the_usual() {
        let usual = account(ChoiceKind::DefaultLogin, None);
        assert_eq!(at(None, &usual, true).unwrap(), "window");
        assert_eq!(at(None, &usual, false).unwrap(), "native, said why");
        assert_eq!(at(Some("native"), &usual, true).unwrap(), "native");
        let set = account(ChoiceKind::DefaultLogin, Some("native"));
        assert_eq!(at(None, &set, true).unwrap(), "native");
        assert_eq!(at(Some("claude-code"), &set, true).unwrap(), "window");
        // Asked for by name, a missing program is said where it is looked for.
        assert_eq!(at(Some("claude-code"), &usual, false).unwrap(), "window");
        let gone = account(ChoiceKind::DefaultLogin, Some("gone"));
        assert!(
            at(None, &gone, true)
                .unwrap_err()
                .hint
                .unwrap()
                .contains("native")
        );
    }

    #[test]
    fn an_account_without_a_login_runs_on_ours_and_never_in_the_window() {
        let keys = account(served(), None);
        assert_eq!(at(None, &keys, true).unwrap(), "native");
        let refused = at(Some("claude-code"), &keys, true).unwrap_err();
        assert_eq!(refused.code, exit::USAGE);
        assert!(refused.message.contains("\"work\""), "{}", refused.message);
    }

    #[test]
    fn our_options_are_taken_from_among_the_words_and_the_rest_keeps_its_order() {
        let got = said(&words(&["work", "--on", "native", "fix it", "--tier=T3"])).unwrap();
        assert_eq!(got.on.as_deref(), Some("native"));
        assert_eq!(got.tier.as_deref(), Some("T3"));
        assert_eq!(got.rest, words(&["work", "fix it"]));
        let behind = said(&words(&["work", "--", "--on", "x"])).unwrap();
        assert_eq!(
            (behind.on, behind.rest),
            (None, words(&["work", "--", "--on", "x"]))
        );
        assert!(said(&words(&["work", "--on"])).is_err());
    }

    #[test]
    fn a_quoted_prompt_is_one_and_the_words_of_another_program_are_refused() {
        assert_eq!(prompt(&[]).unwrap(), None);
        assert_eq!(
            prompt(&words(&["fix the test"])).unwrap().as_deref(),
            Some("fix the test")
        );
        for other in [
            &["mcp", "list"][..],
            &["doctor"],
            &["-c"],
            &["--resume all of it"],
        ] {
            let refused = prompt(&words(other)).unwrap_err();
            assert!(
                refused.hint.unwrap().contains("--on claude-code"),
                "{other:?}"
            );
        }
    }
}
