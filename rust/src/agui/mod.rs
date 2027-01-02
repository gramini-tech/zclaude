//! AG-UI 1.0, the open protocol between an agent and whatever shows it: its types, a session's log
//! told in it, and the screen that a stream of it gives. Nothing of it is stored; the log is the truth.

pub mod edits;
pub mod event;
pub mod input;
pub mod led;
pub mod patch;
pub mod rules;
pub mod screen;
pub mod tell;
pub(crate) mod words;

/// Before the name of what cdeck adds to the standard: in metadata, and in kinds of activities.
pub const OURS: &str = "cdeck";

#[cfg(test)]
mod tests;
