//! The one place where Native speaks to the house, which keeps what a project has taught.

use super::boot::Places;
use crate::house;
use crate::model::env::Env;
use crate::session::block::Block;

/// Have the house remember what the person says is to stand.
pub async fn hears(text: String, places: &Places, env: &Env) {
    let (at, env) = (places.clone(), env.clone());
    // It says itself in the log why it could not.
    let _ = tokio::task::spawn_blocking(move || house::start::hear(&text, &at, &env)).await;
}

/// The answer to `/remember`, `/rules` or `/house`, which it reads as they are typed in a terminal.
pub fn answers(line: &str, places: &Places, env: &Env) -> Result<Vec<Block>, String> {
    house::start::command(line.trim(), places, env)
        .unwrap_or_else(|| Err("The house does not know that.".to_owned()))
        .map(|text| vec![Block::text(text)])
}
