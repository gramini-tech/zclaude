//! cdeck's model of the machine: paths, profiles, the route table, usage and logins,
//! read and written exactly as the Node version does while both run.

pub mod active;
pub mod again;
pub mod api;
pub mod cipher;
pub mod cli;
pub mod collate;
pub mod credentials;
#[cfg(test)]
pub mod dice;
pub mod disk;
pub mod door;
pub mod editors;
pub mod effort;
pub mod env;
pub mod fits;
pub mod folder;
pub mod hook_files;
pub mod js;
pub mod jsonc;
pub mod jwt;
pub mod kept;
pub mod keychain;
pub mod kill_switch;
pub mod kinds;
pub mod launch;
pub mod lines;
pub mod lock;
pub mod logger;
pub mod p256;
pub mod pairs;
pub mod paths;
pub mod pool;
pub mod proc;
pub mod readings;
pub mod registry;
pub mod rhythm;
pub mod roles;
pub mod route_table;
pub mod router_state;
pub mod runner;
pub mod secret;
pub mod sessions;
pub mod settings;
pub mod shut;
pub mod spelling;
pub mod store;
#[cfg(test)]
pub mod testkit;
pub mod tiers;
pub mod time;
pub mod usage;
pub mod version;
pub mod view;
pub mod web;
