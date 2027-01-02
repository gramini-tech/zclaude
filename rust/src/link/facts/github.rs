//! Under which names this machine may make a repository on GitHub: that of each account that `gh` is
//! signed in to, and of the organisations it belongs to. Its token is never read.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;

use crate::model::proc;

const LIMIT: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
struct Status {
    #[serde(default)]
    hosts: std::collections::BTreeMap<String, Vec<Account>>,
}

#[derive(Deserialize)]
struct Account {
    login: String,
    state: String,
    active: bool,
}

fn said(gh: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new(gh);
    command.args(args).env("GH_PROMPT_DISABLED", "1");
    String::from_utf8(proc::output(&mut command, LIMIT).ok()??).ok()
}

/// Empty where nobody is signed in, or `gh` does not say.
pub fn names(gh: &Path) -> Vec<String> {
    let status = said(gh, &["auth", "status", "--json", "hosts"]);
    let mut names: Vec<String> = of_status(&status.unwrap_or_default()).into_iter().collect();
    if !names.is_empty() {
        let organisations = said(gh, &["api", "user/orgs", "--jq", ".[].login"]);
        names.extend(
            organisations
                .iter()
                .flat_map(|all| all.lines())
                .map(str::to_owned),
        );
    }
    names
}

/// The account of github.com that `gh` works with.
fn of_status(said: &str) -> Option<String> {
    let status: Status = serde_json::from_str(said).ok()?;
    let mut accounts = status
        .hosts
        .into_iter()
        .find(|(host, _)| host == "github.com")?
        .1;
    accounts.retain(|account| account.active && account.state == "success");
    accounts.pop().map(|account| account.login)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_account_that_it_works_with_counts_and_only_while_its_sign_in_holds() {
        let of = |state: &str, active: bool| {
            let said = format!(
                r#"{{"hosts":{{"github.com":[{{"login":"kim","state":"{state}","active":{active}}}]}}}}"#
            );
            of_status(&said)
        };
        assert_eq!(of("success", true).as_deref(), Some("kim"));
        assert_eq!(of("error", true), None);
        assert_eq!(of("success", false), None);
        assert_eq!(of_status("unknown flag: --json"), None);
        assert_eq!(of_status(r#"{"hosts":{}}"#), None);
    }
}
