//! The inbox: one live chat between a person and all main agents. It holds what was said to
//! somebody; what an agent thinks and does stays in its session's log.
//!
//! | file | what is in it |
//! |---|---|
//! | [`post`] | one post |
//! | [`book`] | the posts of one machine, as they lie on the disk of each |
//! | [`room`] | what the posts of a conversation come to: threads, marks, what is unread and open |
//! | [`channels`], [`recall`] | conversations that belong to no session, and what is found in them |
//! | [`scribe`] | which posts a session's log makes |
//! | [`handed`] | what a post of the person's comes to for the sessions |
//! | [`search`] | what was said somewhere |
//! | [`is`], [`books`] | whose folder it is, and all its books |
//! | [`chat`] | all books and conversations of this machine's copy |
//! | [`offsite`] | what lies of it in the owner's Firestore |
//! | [`tidy`] | what this machine need not keep |
//! | [`exchange`], [`looks`] | what another machine gets of it, and what a surface shows |

pub mod book;
mod books;
pub mod channels;
pub mod chat;
pub mod exchange;
pub mod handed;
mod is;
pub mod looks;
pub mod offsite;
pub mod post;
pub mod recall;
pub mod room;
pub mod scribe;
pub mod search;
#[cfg(test)]
mod tests;
pub mod tidy;
