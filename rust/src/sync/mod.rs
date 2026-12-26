//! Sync between machines: the vault, device sealing, rounds and remote login (Node's sync/ and sync-commands).
//!
//! Interop with Node machines on the same vault is byte for byte: the crypto, the journal, the hash that
//! decides what changed and the state file are Node's, proved by goldens Node's own writers made
//! (rust/goldens/sync).
// Test code reads plainly rather than by the pedantic style lints that guard the product code.
#![cfg_attr(
    test,
    allow(
        clippy::assert_is_empty,
        clippy::bool_assert_comparison,
        clippy::ignored_unit_patterns,
        clippy::let_and_return,
        clippy::semicolon_if_nothing_returned,
        clippy::similar_names,
        clippy::single_match_else,
        clippy::type_complexity
    )
)]

pub mod add;

pub mod api;
pub mod apply;
pub mod ask;
pub mod collate;
pub mod commands;
pub mod config;
pub mod crypto;
pub mod devices;
pub mod drive;
pub mod engine;
pub mod error;
pub mod google;
pub mod journal;
pub mod keys_agent;
#[cfg(test)]
mod lineage_tests;
pub mod local;
pub mod login;
pub mod login_api;
pub mod login_cmd;
pub mod mint;
pub mod mint_pages;
pub mod on;
pub mod ops;
pub mod remote_login;
pub mod run;
pub mod secrets;
pub mod services;
pub mod state;
pub mod terminal;
#[cfg(test)]
mod testkit;
pub mod vault;
pub mod watch;

pub use api::api;
pub use commands::command;
pub use keys_agent::run_keys_agent;
pub use ops::run_round;
pub use run::run_watch;

/// Set what stands under a key in an ordered list; a key that is there keeps its place.
fn set_in_place<T>(list: &mut Vec<(String, T)>, key: &str, value: T) {
    match list.iter_mut().find(|(k, _)| k == key) {
        Some((_, held)) => *held = value,
        None => list.push((key.to_owned(), value)),
    }
}
