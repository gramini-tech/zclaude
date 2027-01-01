//! The daemon's side of the inbox: what sessions say goes into it, what the person writes in it
//! goes to their sessions, and every machine of the fleet has all of it.
//!
//! | file | what is in it |
//! |---|---|
//! | [`scribing`] | from the logs of the sessions here to posts |
//! | [`handing`] | from the person's posts to the sessions here |
//! | [`noting`] | what agents note for each other and for the person, and look up there |
//! | [`trouble`] | what stands still in the fleet, for its channel |
//! | [`later`] | what is said to a session whose machine does not answer |
//! | [`here`] | whether the person is at a screen |
//! | [`keeping`] | what lies of it in Firestore |
//! | [`tidying`] | what this machine lets go |
//! | [`passing`] | between two machines |
//! | [`files`] | pictures and files, from where they are to where they are opened |
//! | [`calls`], [`writing`] | what a surface asks, and what the person writes from it |

mod calls;
mod files;
mod handing;
mod here;
mod keeping;
mod later;
pub(super) mod noting;
mod passing;
mod scribing;
mod tidying;
mod trouble;
mod writing;

pub(super) use files::named;
pub(super) use here::Sign;
pub(super) use keeping::Known;
pub(super) use tidying::Size;

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::watch;

use super::Links;
use crate::inbox::chat::Chat;
use crate::model::api::ApiError;
use crate::model::pool;
use crate::router::server::Router;

/// Where it lies, in the folder of what the fleet has here.
const FOLDER: &str = "inbox";

/// This machine's copy, which is another one once the machine is in another fleet.
type Inbox = watch::Receiver<Option<Arc<Chat>>>;

/// The copy as soon as it was read. Whoever goes on with it begins again when `inbox` changes.
async fn is_open(inbox: &mut Inbox) -> Arc<Chat> {
    loop {
        if let Some(chat) = inbox.borrow_and_update().clone() {
            return chat;
        }
        if inbox.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl Links {
    fn inbox_folder(&self) -> PathBuf {
        self.home.fleet().join(FOLDER)
    }

    /// This machine's copy, once it was read.
    pub fn inbox(&self) -> Option<Arc<Chat>> {
        self.inbox.borrow().clone()
    }

    pub(super) fn inbox_or(&self) -> Result<Arc<Chat>, ApiError> {
        let none = || ApiError::conflict("The inbox is still being read. Try again in a moment.");
        self.inbox().ok_or_else(none)
    }

    /// All that goes on with it, as long as the daemon runs.
    pub(super) async fn keeps_the_inbox(self: Arc<Self>, router: Arc<Router>) {
        let of = || Arc::clone(&self);
        tokio::join!(
            of().open_inbox(),
            of().scribes(Arc::clone(&router)),
            of().hands_on(router),
            of().keeps_it_tidy(),
            of().reports_trouble(),
        );
    }

    /// Read it as soon as it is known who this machine is, and anew when it is in another fleet.
    async fn open_inbox(self: Arc<Self>) {
        let mut renewed = self.renewed.subscribe();
        let mut of = None;
        loop {
            renewed.mark_unchanged();
            let now = self.kept().map(|kept| {
                let me = kept.store.keys.id.clone();
                (me, kept.held.head.fleet.clone())
            });
            if let Some((me, fleet)) = now.clone().filter(|_| now != of) {
                let dir = self.inbox_folder();
                let opened = pool::blocking(move || Chat::open(dir, &me, &fleet)).await;
                match opened {
                    Ok(chat) => {
                        self.inbox.send_replace(Some(Arc::new(chat)));
                        of = now;
                    }
                    Err(error) => tracing::error!(%error, "the inbox could not be read"),
                }
            }
            if renewed.changed().await.is_err() {
                return;
            }
        }
    }
}
