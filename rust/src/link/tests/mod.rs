//! Several daemons with lines between them.

#[cfg(unix)]
mod browser;
#[cfg(unix)]
mod google;
#[cfg(unix)]
mod holds;
#[cfg(unix)]
mod inbox;
#[cfg(unix)]
mod long;
#[cfg(unix)]
mod machines;
#[cfg(unix)]
mod moves;
#[cfg(unix)]
mod near;
#[cfg(unix)]
mod rings;
#[cfg(unix)]
mod starter;
#[cfg(unix)]
pub(crate) mod terminals;
#[cfg(unix)]
mod together;
#[cfg(unix)]
mod told;
