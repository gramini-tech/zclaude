//! What cdeck's programs say to each other over gRPC: `proto/cdeck.proto`, made into Rust by
//! `scripts/wire.sh`. It runs on the HTTP/2 lines that there are; no listener and no dialler of
//! its own.

pub mod codec;
#[allow(clippy::all, clippy::pedantic, clippy::restriction)]
pub mod made;
pub mod over;
