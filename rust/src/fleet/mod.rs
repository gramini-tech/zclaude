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
//! | [`offsite`], [`depot`] | what of it lies at Google, and the two places for it |
//! | [`drive`], [`cloud`] | a folder in the owner's Drive, or the Firestore of their browser deck |
//! | [`google`] | asking there with a lasting sign-in |
//! | [`code`], [`browsers`] | the six digits that let a browser in, and which were let in |
//! | [`seal`], [`sealed`] | files there that only the fleet's machines open |
//! | [`store`] | the same on this machine's disk, sealed |

pub mod age;
mod bech32;
pub mod bring;
pub mod browsers;
pub mod claim;
pub mod cloud;
pub mod code;
pub mod computer;
pub mod depot;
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
