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
//! | [`who`], [`bring`] | who an account is, and what a machine that joins brings along |
//! | [`gone`] | what one that was taken out still knows |
//! | [`recovery`] | the passphrase that opens the fleet when no machine is there |
//! | [`knock`] | the digits by which a machine that joins is told from another |
//! | [`claim`], [`turn`] | which machine may renew a login, and its asking |
//! | [`logins`] | the logins among them, and who asks for a newer one |
//! | [`drive`], [`offsite`] | what of it is in the owner's Google Drive |
//! | [`seal`], [`sealed`] | files there that only the fleet's machines open |
//! | [`store`] | the same on this machine's disk, sealed |

pub mod age;
mod bech32;
pub mod bring;
pub mod claim;
pub mod computer;
#[cfg(test)]
mod dice;
pub mod drive;
pub mod entries;
mod gone;
pub mod google;
pub mod keys;
pub mod knock;
pub mod leader;
pub mod logins;
pub mod members;
pub mod offsite;
pub mod recovery;
pub mod rows;
pub mod seal;
pub mod sealed;
pub mod store;
#[cfg(test)]
pub mod testkit;
mod turn;
pub mod variables;
pub mod who;
