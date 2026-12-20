//! `zclaude sync add <ssh-host> [--no-login]`: join a machine reached over SSH to the vault and
//! sign its Claude accounts in, all from here (src/sync/remote-join.js).

use zclaude_core::cli::{CliError, Outcome};
use zclaude_core::env::Env;
use zclaude_core::paths::Home;

pub fn command(_home: &Home, _env: &Env, _names: &[String], _no_login: bool) -> Outcome {
    Err(CliError::internal(
        "`zclaude sync add` is not built in Rust yet",
    ))
}
