//! `cdeck session <id>`: the process a session works in, on this machine or in the container that the
//! session has. What it does there is in [`super::worker`].

use std::path::PathBuf;
use std::process::ExitCode;

use tokio::io::AsyncBufReadExt as _;

use super::container;
use super::ids::SessionId;
use super::log;
use super::worker::{Dial, work};
use crate::clock::{self, Keeper};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool::blocking;

/// `inside`: in the container that the session has, started by the process outside it.
pub fn main(id: &str, inside: bool, env: &Env) -> ExitCode {
    let ended = start(id, inside, env);
    let ended = ended.inspect_err(|error| tracing::error!(session = id, "{error:#}"));
    ended.map_or(ExitCode::FAILURE, |()| ExitCode::SUCCESS)
}

fn start(id: &str, inside: bool, env: &Env) -> anyhow::Result<()> {
    let run = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let ended = run.block_on(async {
        clock::begin(&Home::from_env(env)?, env, Keeper::Worker);
        if inside {
            crate::fleet::variables::hide_what_was_given(env);
            in_container(id.into(), env).await
        } else {
            here(id.into(), env).await
        }
    });
    // Nothing is left that has to end by itself.
    run.shutdown_background();
    ended
}

/// The worker in a session's container: what comes after the first line is the other side's.
async fn in_container(id: SessionId, env: &Env) -> anyhow::Result<()> {
    let (from, to) = container::wire::ends()?;
    let mut from = tokio::io::BufReader::new(from);
    let mut said = String::new();
    from.read_line(&mut said).await?;
    let dial = serde_json::from_str(&said)?;
    container::wire::begin(from, to).await?;
    let (home, program) = this(env)?;
    work(&home, &id, env.clone(), dial, program, None).await
}

async fn here(id: SessionId, env: &Env) -> anyhow::Result<()> {
    let dial = given().await?;
    let (home, program) = this(env)?;
    let ends = log::dir_of(&home, &id).and_then(|dir| log::ends(&dir, 0));
    let opened = ends?.0;
    let mut fault = None;
    if opened.image.is_some() {
        fault = container::led(&home, &opened, &dial, env).await?;
        if fault.is_none() {
            return Ok(());
        }
    }
    work(&home, &id, env.clone(), dial, program, fault).await
}

/// Who to dial, from the standard input.
async fn given() -> anyhow::Result<Dial> {
    let said = blocking(|| std::io::read_to_string(std::io::stdin())).await?;
    Ok(serde_json::from_str(&said)?)
}

/// Where this program keeps its things, and what it is.
fn this(env: &Env) -> anyhow::Result<(Home, PathBuf)> {
    Ok((Home::from_env(env)?, std::env::current_exe()?))
}
