//! cdeck's router: the proxy every Claude Code session talks to.

pub mod affinity;
pub mod attempt;
pub mod attribution;
pub mod check;
pub mod classify;
pub mod control;
pub mod harness;
pub mod headers;
pub mod ledger;
pub mod listen;
pub mod locks;
pub mod machine;
pub mod pace;
pub mod placing;
pub mod rank;
pub mod ranker;
pub mod safeguard;
pub mod select;
pub mod server;
pub mod sessions;
mod signed;
pub mod snapshot;
pub mod sse;
pub mod terminate;
pub mod translated;
pub(crate) mod workers;

#[cfg(test)]
pub(crate) mod tests;
