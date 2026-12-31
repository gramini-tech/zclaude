//! The router end to end on scratch ports, and against goldens from Node's own code.

mod attempts;
mod command_check;
pub(crate) mod deck_contract;
mod editor;
mod goldens_node;
mod helpers_route;
#[cfg(unix)] // its agent is a shell script
mod led;
mod new_account;
mod phone;
mod relay;
#[cfg(unix)] // its agent is a shell script
mod research;
mod roles;
mod routing_golden;
mod routing_research;
mod seat;
mod update;
