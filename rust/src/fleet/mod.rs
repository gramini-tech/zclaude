//! What the machines of one person know of each other, and who of them writes for all.
//!
//! | file | what is in it |
//! |---|---|
//! | [`rows`] | what each machine says of itself, and who has which of it |
//! | [`leader`] | which machine leads |
//! | [`age`] | files sealed to the machines |
//! | [`keys`], [`computer`] | who this machine is |
//! | [`entries`] | what the machines have in common |
//! | [`members`] | the machines, and who let each in |
//! | [`knock`] | the digits by which a machine that joins is told from another |
//! | [`claim`], [`turn`] | which machine may renew a login, and its asking |
//! | [`store`] | the same on this machine's disk, sealed |

pub mod age;
mod bech32;
pub mod claim;
pub mod computer;
#[cfg(test)]
mod dice;
pub mod entries;
pub mod keys;
pub mod knock;
pub mod leader;
pub mod members;
pub mod rows;
pub mod store;
mod turn;
