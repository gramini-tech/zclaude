//! `cdeck router snapshot`: what the router would choose from now.

use anyhow::Result;

use crate::model::cli;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::tiers::Tier;
use crate::router::machine::Machine;

/// What the router's machine layer sees, read only: accounts with the tiers each can take,
/// the ranking per tier, Z.ai profiles and local servers. Nothing is written.
pub fn show() -> Result<()> {
    let env = Env::process();
    let home = Home::from_env(&env)?;
    let machine = Machine::new(home, env, std::env::current_dir().unwrap_or_default());
    let snap = machine.snapshot();
    for account in &snap.accounts {
        cli::out(&format!(
            "account  {:<14} can take: {}",
            account.name,
            if account.eligible.is_empty() {
                "nothing".into()
            } else {
                account
                    .eligible
                    .iter()
                    .map(|t| t.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
    }
    for tier in Tier::ALL {
        cli::out(&format!(
            "rank     {tier:<7} {}",
            snap.ranked
                .get(&tier)
                .map_or_else(String::new, |r| r.join(" > "))
        ));
    }
    cli::out(&format!("zai      {}", snap.zai.join(", ")));
    for profile in &snap.models {
        cli::out(&format!(
            "models   {} ({}), models: {}",
            profile.name,
            profile.identity,
            profile
                .models
                .iter()
                .map(|(id, tier)| tier.map_or_else(|| id.clone(), |t| format!("{id} {t}")))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    cli::out(&format!("harness  {}", snap.harness.join(", ")));
    for server in &snap.local {
        cli::out(&format!(
            "local    {} {} as {} (tools: {})",
            server.name, server.model, server.serves, server.tools
        ));
    }
    Ok(())
}
