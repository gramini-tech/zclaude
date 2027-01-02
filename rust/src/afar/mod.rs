//! Leading the fleet from afar: a browser anywhere has a line to a machine of the fleet that nobody in
//! between can read.
//!
//! | file | what is in it |
//! |---|---|
//! | [`noise`] | the sealed line |
//! | [`cpace`] | how a browser shows that it was given the six digits, without saying them |
//! | `field` | the arithmetic that both need beside the library |
//! | [`frames`], [`calls`] | the calls on a line, and how they are answered |
//! | [`relay`] | who carries the messages of both ends |
//! | [`near`] | the same between a browser and the machine that it runs on, when nobody carries them |

pub mod calls;
pub mod cpace;
mod field;
pub mod frames;
pub mod near;
pub mod noise;
pub mod relay;
#[cfg(test)]
pub mod testkit;
