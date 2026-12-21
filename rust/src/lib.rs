//! zclaude: the daemon (router, console, API) and the command line, one library.
//! `model` is the machine's state as files; `router` the daemon; the rest are the
//! command areas, each answering its API paths and its commands.

pub mod accounts;
pub mod admin;
pub mod host;
pub mod launch;
pub mod model;
pub mod ops;
pub mod router;
pub mod service;
pub mod sync;
pub mod ui;
