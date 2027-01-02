//! A repository on GitHub for a folder, made by `gh` under the sign-in that it has there. Its token is
//! never read.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::model::env::Env;
use crate::model::proc::run;
use crate::model::router_state::hostname;
use crate::native::shell_env;
use crate::session::ground::{Repository, Undone};

/// With the first push.
const MAKES: Duration = Duration::from_mins(30);

/// A name that GitHub takes, and that no program reads as an option.
fn is_name(name: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    !name.is_empty() && !name.starts_with('-') && name.chars().all(fits)
}

fn args(repository: &Repository) -> Vec<String> {
    let Repository { owner, name, open } = repository;
    let seen_by = if *open { "--public" } else { "--private" };
    let whole = format!("{owner}/{name}");
    let args = ["repo", "create", &whole, seen_by, "--source=.", "--push"];
    args.map(str::to_owned).to_vec()
}

/// Have `gh` do it; else why not.
fn create(env: &Env, folder: &Path, args: &[String]) -> Result<(), String> {
    let gh = shell_env::program(env, "gh");
    let gh = gh.ok_or_else(|| format!("there is no `gh` on {}.", hostname()))?;
    let mut gh = Command::new(gh);
    gh.args(args).current_dir(folder);
    // It needs git, and the person's own folder, where its sign-in is.
    gh.envs(shell_env::whole_held(env));
    gh.env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    let ran = run(&mut gh, None, MAKES).map_err(|error| error.to_string())?;
    let why = || crate::model::logger::redact(&ran.text());
    ran.ok.then_some(()).ok_or_else(why)
}

/// What was made; or why not, with the command that tries it again.
pub(super) fn make(env: &Env, folder: &Path, repository: &Repository) -> Result<String, Undone> {
    let Repository { owner, name, open } = repository;
    let whole = format!("github.com/{owner}/{name}");
    let failed = |why: String, again| Undone {
        why: format!("{whole} was not made: {why}"),
        again,
    };
    let args = args(repository);
    let again = Some(format!("gh {}", args.join(" ")));
    [owner, name]
        .iter()
        .all(|name| is_name(name))
        .then_some(())
        .ok_or_else(|| failed("that is no name of a repository.".to_owned(), None))?;
    create(env, folder, &args).map_err(|why| failed(why, again))?;
    let seen = if *open { "public" } else { "private" };
    Ok(format!("Made {whole}, {seen}, and pushed to it"))
}
