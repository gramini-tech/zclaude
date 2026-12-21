//! zclaude's router: the proxy every Claude Code session talks to.

pub mod affinity;
pub mod attempt;
pub mod attribution;
pub mod check;
pub mod classify;
pub mod control;
pub mod headers;
pub mod helpers;
pub mod ledger;
pub mod locks;
pub mod machine;
pub mod pace;
pub mod rank;
pub mod ranker;
pub mod retry;
pub mod safeguard;
pub mod select;
pub mod server;
pub mod sse;

#[cfg(test)]
mod tests;
