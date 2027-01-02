//! A session is where work happens, whichever harness does it. Seven words carry it:
//!
//! - an [`event::Event`] happened, is numbered and never changes; together they are the
//!   session's [`log`], which one worker writes;
//! - an [`order::Order`] is someone wanting something; it counts when an event says so;
//! - an [`ask::Ask`] wants a value back;
//! - a [`block::Block`] is something to look at, as typed data;
//! - a [`pile`] is bytes with a name, read by range and never carried in an event;
//! - a [`reading::Reading`] is anything worked out from events, and is stored nowhere.

pub mod account;
pub mod ask;
pub mod block;
pub mod called;
pub mod container;
pub mod copy;
pub mod daemon;
pub mod event;
pub mod fleet;
pub mod ground;
pub mod handoff;
pub mod ids;
pub mod journal;
pub mod list;
pub mod live;
pub mod log;
pub mod options;
pub mod order;
pub mod pile;
pub mod posted;
pub mod process;
pub mod reading;
pub mod retain;
pub mod talk;
pub mod wired;
pub mod word;
pub mod worker;
