//! Profiles and the accounts behind them (Node's profile-commands, profiles/,
//! account-commands, accounts/, oauth, zai-login): adding, listing, showing,
//! signing in and out, renaming, removing, checking, and which account the
//! router ranks first. The daemon answers the API calls; the command line parses, asks
//! its questions and prints.

pub mod access;
pub mod api;
pub(crate) mod api_harness;
mod api_key;
mod api_lock;
mod api_login;
pub mod before;
pub mod best;
pub mod binding;
pub mod change;
pub mod claude_bin;
pub(crate) mod client;
pub mod clock;
mod cmd_add;
mod cmd_agent;
pub(crate) mod cmd_follow;
mod cmd_lock;
mod cmd_login;
mod cmd_manage;
pub(crate) mod cmd_model;
mod cmd_read;
mod cmd_shell;
pub mod company;
pub mod create;
pub mod doctor;
pub mod follow;
pub mod fsx;
pub mod google;
pub mod google_drive;
mod google_program;
pub mod http;
pub mod identity;
pub mod list;
pub mod local;
pub(crate) mod login_flow;
pub mod model_account;
pub mod oauth;
mod oauth_flow;
pub mod paths;
pub mod probe;
pub mod record;
pub mod roles;
pub mod seed;
pub mod server;
pub mod servers;
pub mod settings_sync;
pub mod settle;
pub mod shadow;
pub mod share;
mod show;
pub mod store;
pub mod support;
pub mod zai;

/// The calls this area answers; `None` when the path is not this area's.
#[must_use]
pub fn api(
    ctx: &crate::model::api::Ctx<'_>,
    call: &crate::model::api::Call,
) -> Option<crate::model::api::Reply> {
    let _alone = change::alone_for(call);
    api::api(ctx, call)
}

const SUBCOMMANDS: [&str; 17] = [
    "add",
    "list",
    "show",
    "login",
    "logout",
    "rename",
    "remove",
    "check",
    "shell",
    "env",
    "best",
    "share",
    "roles",
    "lock",
    "unlock",
    "providers",
    "agent",
];

/// The `cdeck account` commands this area owns.
pub fn command(
    parsed: &crate::model::cli::Parsed,
    env: &crate::model::env::Env,
) -> crate::model::cli::Outcome {
    use crate::model::cli::CliError;
    let one_of = || format!("One of: {}.", SUBCOMMANDS.join(", "));
    match parsed.arg(0) {
        None => Err(CliError::usage("`cdeck account` needs a subcommand.").with_hint(one_of())),
        Some("add") => cmd_add::add(parsed, env),
        Some("list") => cmd_read::list(parsed, env),
        Some("show") => cmd_read::show(parsed, env),
        Some("best") => cmd_read::best(parsed, env),
        Some("check") => cmd_read::check(parsed, env),
        Some("remove") => cmd_manage::remove(parsed, env),
        Some("rename") => cmd_manage::rename(parsed, env),
        Some("share") => cmd_manage::share(parsed, env),
        Some("providers") => cmd_model::providers(parsed),
        Some("agent") => cmd_agent::command(parsed, env),
        Some("roles") => roles::command(parsed, env),
        Some("lock") => cmd_lock::lock(parsed, env),
        Some("unlock") => cmd_lock::unlock(parsed, env),
        Some("login") => cmd_login::login(parsed, env),
        Some("logout") => cmd_login::logout(parsed, env),
        Some("shell") => cmd_shell::shell(parsed, env),
        Some("env") => cmd_shell::env_command(parsed, env),
        Some(other) => Err(
            CliError::usage(format!("`cdeck account {other}` is not a command."))
                .with_hint(one_of()),
        ),
    }
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod api_tests;
#[cfg(test)]
#[path = "best_tests.rs"]
mod best_tests;
#[cfg(test)]
#[path = "goldens_tests.rs"]
mod goldens_tests;
#[cfg(test)]
#[path = "google_tests.rs"]
mod google_tests;
#[cfg(test)]
#[path = "local_tests.rs"]
mod local_tests;
#[cfg(test)]
#[path = "settings_tests.rs"]
mod settings_tests;
#[cfg(test)]
#[path = "share_tests.rs"]
mod share_tests;
#[cfg(test)]
#[path = "sign_in_tests.rs"]
mod sign_in_tests;
#[cfg(test)]
#[path = "test_support.rs"]
pub(crate) mod test_support;
#[cfg(test)]
#[path = "timing_tests.rs"]
mod timing_tests;
#[cfg(test)]
#[path = "zai_tests.rs"]
mod zai_tests;
