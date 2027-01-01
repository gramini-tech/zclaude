//! The terminal interface (Node's ui/): the splash wordmark, the prompts and
//! their look, and the profile picker. A prompt is a `prompt::View` run by the
//! `prompt` engine over an `Io`: on a terminal (`prompt::Terminal`, stdin in
//! raw mode, stdout for the frames) or over a recorded script in the tests.
//! The frames are Node's byte for byte: the goldens in `goldens/ui/` are what
//! `goldens/ui` recorded from version 0.6.7's own prompts.

pub mod ansi;
pub mod banner;
pub mod blocks;
pub mod browser;
pub mod input;
pub mod keys;
pub mod markdown;
pub mod menu;
pub mod notice;
pub mod pick;
pub mod prompt;
pub mod screen;
pub mod select;
pub mod terminal;
pub mod theme;
pub mod wizard;

pub use prompt::{Interrupted, ask};

#[cfg(test)]
mod goldens_tests;
