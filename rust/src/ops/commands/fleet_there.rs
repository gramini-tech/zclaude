//! What `cdeck fleet add` runs on the machine that it brings in, over ssh.

use std::io::Read as _;

use serde_json::{Value, json};

use crate::fleet::members::Member;
use crate::fleet::store::{Held, Sealed, Store};
use crate::link::book;
use crate::mirror;
use crate::model::api::Ctx;
use crate::model::cli::{self, CliError, Outcome, exit};
use crate::model::env::Env;
use crate::model::paths::Home;

fn store_of(env: &Env) -> Result<(Home, Store, Held), CliError> {
    let failed = |why: String| CliError::internal(why);
    let home = Home::from_env(env).map_err(|e| failed(e.to_string()))?;
    let store = Store::of(&home).map_err(|e| failed(e.to_string()))?;
    let held = store.held().map_err(|e| failed(e.to_string()))?;
    Ok((home, store, held))
}

/// `cdeck fleet key`: what another machine needs to let this one in, read over ssh by `fleet add`.
pub fn key(env: &Env) -> Outcome {
    let (home, store, held) = store_of(env)?;
    let others = held.entries.members().len().saturating_sub(1);
    let me = held.entries.member(&store.keys.id);
    let me: Option<Member> = me.map(|me| book::myself(&home, me));
    cli::print_json(&json!({
        "member": me, "fleet": held.head.fleet, "name": held.head.name, "others": others,
    }));
    Ok(exit::OK)
}

/// `cdeck fleet take`: come into the fleet whose store is on the standard input.
pub fn take(env: &Env) -> Outcome {
    let (home, _, held) = store_of(env)?;
    if held.entries.members().len() > 1 {
        return Err(
            CliError::usage(format!("This machine is in the fleet {}.", held.head.name))
                .with_hint("Leave it first: cdeck fleet leave"),
        );
    }
    let mut given = String::new();
    let read = std::io::stdin().read_to_string(&mut given);
    read.map_err(|e| CliError::internal(e.to_string()))?;
    let given: Value = serde_json::from_str(&given).unwrap_or_default();
    let by = given
        .get("by")
        .cloned()
        .and_then(|by| serde_json::from_value(by).ok());
    let (Some(sealed), Some(by)) = (Sealed::from_text(&given), by) else {
        return Err(CliError::usage(
            "That is no store. `cdeck fleet add` on the other machine gives it.",
        ));
    };
    let ctx = Ctx {
        home: &home,
        env,
        emit: &|_| {},
    };
    mirror::join(&ctx, &sealed, &by).map_err(CliError::internal)?;
    cli::success(&format!("This machine is in {}.", sealed.head.name));
    Ok(exit::OK)
}
