//! `cdeck stats [<session>] [--days <n>] [--json]`: what was used, what for, and who waited.

use std::io::IsTerminal as _;

use super::{connect, session_at};
use crate::model::api::query_value;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::session::block::Block;
use crate::ui::blocks::{Look, render_all};
use crate::ui::terminal;
use crate::ui::theme::Theme;

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    if parsed.arg(1).is_some() {
        return Err(CliError::usage("Name one session.")
            .with_hint("cdeck stats [<session>] [--days <n>] [--json]"));
    }
    let mut client = connect(env)?;
    let mut query = Vec::new();
    if let Some(days) = parsed.value("days") {
        query.push(format!("days={}", query_value(days)));
    }
    if let Some(word) = parsed.arg(0) {
        let id;
        (client, id) = session_at(client, word)?;
        query.push(format!("session={id}"));
    }
    let said = client.get(&format!("stats?{}", query.join("&")))?;
    if parsed.flag("json") {
        cli::print_json(&said);
        return Ok(exit::OK);
    }
    let blocks = said.get("blocks").cloned().unwrap_or_default();
    let blocks: Vec<Block> = serde_json::from_value(blocks)
        .map_err(|error| CliError::internal(format!("the daemon's answer: {error}")))?;
    let is_terminal = std::io::stdout().is_terminal();
    // Into a file or another program, a table keeps its columns.
    let columns = terminal::columns().filter(|_| is_terminal).unwrap_or(200);
    let look = Look::new(Theme::detect(env, is_terminal), columns);
    for (at, block) in blocks.iter().enumerate() {
        if at > 0 {
            cli::out("");
        }
        for line in render_all(std::slice::from_ref(block), look) {
            cli::out(&line);
        }
    }
    Ok(exit::OK)
}
