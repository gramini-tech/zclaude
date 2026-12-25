//! `cdeck account agent`: the agents that work here under logins of their own. Each signs in with
//! its own program; what is kept here is where.

use std::process::Command;

use serde_json::json;

use crate::harness::Harness as _;
use crate::harness::agent::{self, Agent, logins};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::ui::wizard;

fn offered() -> impl Iterator<Item = &'static Agent> {
    agent::all().iter().filter(|agent| agent.offered())
}

/// `cdeck account agent [<agent> <name> [--remove]]`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let Some(id) = parsed.arg(1) else {
        list(&home, parsed, env);
        return Ok(exit::OK);
    };
    let Some(agent) = offered().find(|agent| agent.id() == id) else {
        let ids: Vec<&str> = offered().map(Agent::id).collect();
        return Err(CliError::usage(format!("There is no agent {id}."))
            .with_hint(format!("One of: {}.", ids.join(", "))));
    };
    let Some(name) = parsed.arg(2) else {
        return Err(CliError::usage("What is the login to be called?")
            .with_hint(format!("Example: cdeck account agent {id} work")));
    };
    if parsed.flag("remove") {
        return remove(&home, agent, name, parsed);
    }
    sign_in(&home, agent, name, env)
}

fn list(home: &Home, parsed: &Parsed, env: &Env) {
    let held = logins::read(home, &crate::model::router_state::hostname());
    let rows: Vec<_> = offered()
        .map(|agent| {
            let own = held.iter().filter(|login| login.agent == agent.id());
            let names: Vec<&str> = own.map(|login| login.profile.as_str()).collect();
            (
                agent.id(),
                &agent.row().name,
                agent.found(env).is_some(),
                names,
            )
        })
        .collect();
    if parsed.flag("json") {
        let all = rows.iter().map(|(id, name, installed, logins)| {
            json!({ "id": id, "name": name, "installed": installed, "logins": logins })
        });
        cli::print_json(&json!(all.collect::<Vec<_>>()));
        return;
    }
    for (id, name, installed, logins) in rows {
        let here = if installed { "" } else { " · not installed" };
        let logins = if logins.is_empty() {
            "its own login only".to_owned()
        } else {
            format!("logins: {}", logins.join(", "))
        };
        cli::out(&format!("{id:<10} {name}{here} · {logins}"));
    }
}

/// Run the agent's own sign-in in a folder of its own, and keep the login if it went well.
fn sign_in(home: &Home, agent: &Agent, name: &str, env: &Env) -> Outcome {
    let row = agent.row();
    let Some((_, words)) = row.sign_in.split_first() else {
        return Err(CliError::usage(format!(
            "{} has no sign-in of its own.",
            row.name
        )));
    };
    let Some(program) = agent.found(env) else {
        let fault = agent.missing();
        return Err(CliError::usage(fault.what).with_hint(fault.next));
    };
    let failed = |error: std::io::Error| CliError::internal(format!("The login: {error}"));
    let held = logins::read(home, &crate::model::router_state::hostname())
        .into_iter()
        .find(|login| login.agent == row.id && login.profile == name);
    let is_new = held.is_none();
    let root = match held {
        Some(login) => login.root,
        None => logins::root(home, &row.id, name).map_err(|e| CliError::usage(e.to_string()))?,
    };
    crate::model::store::make_private_dir(&root).map_err(failed)?;
    let ran = Command::new(program)
        .args(words)
        .envs(row.environment(&root))
        .status();
    if ran.as_ref().is_ok_and(std::process::ExitStatus::success) {
        logins::keep(home, &row.id, name, root).map_err(failed)?;
        cli::success(&format!(
            "{} is signed in as \"{name}\". Start a session on it with `cdeck --on {} --account {name}`.",
            row.name, row.id
        ));
        return Ok(exit::OK);
    }
    if is_new {
        std::fs::remove_dir_all(&root).map_err(failed)?;
    }
    let why = ran.map_or_else(|error| error.to_string(), |status| status.to_string());
    Err(CliError::new(
        exit::INTERNAL,
        format!("{} did not sign in ({why}).", row.name),
    ))
}

fn remove(home: &Home, agent: &Agent, name: &str, parsed: &Parsed) -> Outcome {
    let held = logins::read(home, &crate::model::router_state::hostname())
        .into_iter()
        .find(|login| login.agent == agent.id() && login.profile == name);
    let Some(login) = held else {
        return Err(CliError::usage(format!(
            "{} has no login \"{name}\" here.",
            agent.row().name
        )));
    };
    if !parsed.flag("yes") {
        if !cli::interactive() {
            return Err(CliError::usage(
                "Removing a login without a terminal needs --yes.",
            ));
        }
        let question = format!(
            "Remove \"{name}\"? This deletes its login and what the agent kept with it ({}).",
            login.root.display()
        );
        let choices = [("No, keep it", "keep"), ("Yes, remove it", "remove")];
        if wizard::choose(&question, &choices, "keep")? != "remove" {
            return Err(CliError::new(exit::INTERRUPTED, "Nothing was removed."));
        }
    }
    logins::forget(home, &login).map_err(|e| CliError::internal(e.to_string()))?;
    cli::success(&format!("Removed \"{name}\"."));
    Ok(exit::OK)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::harness::agent::fake::Agy;

    fn run(env: &Env, words: &[&str]) -> Outcome {
        let argv = ["account", "agent"].iter().chain(words);
        let argv: Vec<String> = argv.map(|&word| word.to_owned()).collect();
        command(&cli::parse(&argv).unwrap(), env)
    }

    fn names(home: &Home) -> Vec<String> {
        let all = logins::read(home, &crate::model::router_state::hostname());
        all.into_iter().map(|login| login.profile).collect()
    }

    #[test]
    fn a_login_is_kept_when_its_own_program_signed_in_and_in_a_folder_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let agy = Agy::install(dir.path());
        let at = dir.path().join("home");
        let home = Home::at(at.clone());
        let env = Env::from_pairs([
            ("PATH", Agy::path(dir.path()).as_str()),
            ("CDECK_HOME", at.to_str().unwrap()),
        ]);
        let own = at.join("harness/agy/two");
        agy.does("nologin");
        assert!(run(&env, &["agy", "two"]).is_err());
        assert_eq!(names(&home), [""; 0]);
        assert!(!own.exists(), "nothing is left of a sign-in that failed");

        agy.does("text");
        assert_eq!(run(&env, &["agy", "two"]).unwrap(), exit::OK);
        assert_eq!(names(&home), ["two"]);
        let signed_in_at = std::fs::read_to_string(dir.path().join("login")).unwrap();
        assert_eq!(signed_in_at.trim(), own.to_str().unwrap());

        // Signing in again that fails takes nothing away.
        agy.does("nologin");
        assert!(run(&env, &["agy", "two"]).is_err());
        assert_eq!(names(&home), ["two"]);
        assert!(own.is_dir());

        assert!(run(&env, &["agy", "one", "--remove", "--yes"]).is_err());
        assert_eq!(
            run(&env, &["agy", "two", "--remove", "--yes"]).unwrap(),
            exit::OK
        );
        assert_eq!(names(&home), [""; 0]);
        assert!(!own.exists());
    }

    #[test]
    fn an_agent_that_is_not_offered_or_not_installed_and_a_name_with_a_path_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("home");
        let env = Env::from_pairs([
            ("PATH", Agy::path(dir.path()).as_str()),
            ("CDECK_HOME", at.to_str().unwrap()),
        ]);
        let hint = |words: &[&str]| run(&env, words).unwrap_err().hint.unwrap_or_default();
        assert!(hint(&["copilot", "x"]).contains("agy"));
        assert!(hint(&["agy"]).contains("account agent agy"));
        Agy::install(dir.path()).uninstall();
        assert!(hint(&["agy", "x"]).contains("install"));
        Agy::install(dir.path());
        assert!(run(&env, &["agy", "../x"]).is_err());
        assert!(!at.join("harness").exists());
    }
}
