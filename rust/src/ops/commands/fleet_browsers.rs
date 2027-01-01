//! `cdeck fleet browsers`: the browsers that were let in at the owner's browser deck.

use serde_json::{Value, json};

use super::fleet::rows;
use super::{connect, text};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::time::{now_ms, span};

fn said(browser: &Value) -> String {
    let at = |name: &str| browser.get(name).and_then(Value::as_i64);
    let since = at("since_ms").map(|at| format!("{} ago", span(at.abs_diff(now_ms()))));
    let ends = at("until_ms").map_or("", |_| ", a foreign computer, for 12 hours at most");
    format!(
        "{}  let in {}{ends}",
        text(browser, "called"),
        since.unwrap_or_default()
    )
}

/// The one that `name` means, or its key's first letters where several are called so.
fn meant<'a>(all: &'a [Value], name: &str) -> Result<&'a Value, CliError> {
    let is_meant = |one: &&Value| {
        text(one, "called").eq_ignore_ascii_case(name) || text(one, "id").starts_with(name)
    };
    let found: Vec<&Value> = all.iter().filter(is_meant).collect();
    match found.as_slice() {
        [one] => Ok(one),
        [] => Err(CliError::usage("There is no such browser.").with_hint("cdeck fleet browsers")),
        several => {
            let keys = several
                .iter()
                .map(|one| text(one, "id"))
                .map(|id| id.get(..8).unwrap_or(id));
            let keys: Vec<&str> = keys.collect();
            Err(CliError::usage("Several are called so.")
                .with_hint(format!("Name one by its key: {}", keys.join(", "))))
        }
    }
}

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let known = client.get("browsers")?;
    let all = rows(&known, "browsers");
    match (parsed.arg(1), parsed.args.get(2..).unwrap_or_default()) {
        (None, _) if parsed.flag("json") => cli::print_json(&known),
        (None, _) if all.is_empty() => cli::info("No browser was let in."),
        (None, _) => all.iter().for_each(|one| cli::out(&said(one))),
        (Some("remove"), [_, ..]) => {
            let name = parsed.args.get(2..).unwrap_or_default().join(" ");
            let browser = meant(&all, &name)?;
            let done = client.post(
                "browsers/remove",
                &json!({ "browser": text(browser, "id") }),
            )?;
            cli::success(&format!("{} is out.", text(&done, "removed")));
        }
        _ => {
            return Err(CliError::usage("That is not a way to use it.")
                .with_hint("cdeck fleet browsers [remove <name>]"));
        }
    }
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_is_named_by_what_it_is_called_or_by_its_key_where_two_are_called_so() {
        let of = |id: &str, called: &str| json!({ "id": id, "called": called });
        let all = [
            of("aa11", "Safari on iPhone"),
            of("bb22", "Chrome"),
            of("bb33", "Chrome"),
        ];
        assert_eq!(meant(&all, "safari on iphone").unwrap()["id"], "aa11");
        assert_eq!(meant(&all, "bb3").unwrap()["id"], "bb33");
        assert!(
            meant(&all, "Chrome")
                .unwrap_err()
                .hint
                .unwrap()
                .contains("bb22, bb33")
        );
        assert!(meant(&all, "Firefox").is_err());
    }
}
