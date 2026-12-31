//! What this machine holds of its fleet, and the fleet's store as it travels.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::stream::{Stream, StreamExt as _};
use prost::Message as _;
use rustls::ServerConfig;
use rustls::sign::CertifiedKey;
use serde_json::{Value, json};
use tonic::Status;

use super::Links;
use super::book::{self, Book};
use super::{key, tls};
use crate::fleet::entries::Key;
use crate::fleet::store::{Held, Sealed, Store, Trouble};
use crate::model::pool;
use crate::router::server::Router;
use crate::wire::made::{Chunk, Head};

/// The row that says which version a machine has.
pub(super) const STORE: &str = "store";
/// What is larger goes in several messages.
const PIECE: usize = 1 << 20;
/// What this machine holds of its fleet.
pub struct Kept {
    pub store: Store,
    pub held: Held,
    pub book: Book,
    pub(super) own: Arc<CertifiedKey>,
    /// How it is dialled by a machine of the fleet, and by any other.
    pub(super) dialled: [Arc<ServerConfig>; 2],
}

fn said(trouble: &Trouble) -> String {
    let cure = trouble.cure().map(|cure| format!(". Run: {cure}"));
    format!("{trouble}{}", cure.unwrap_or_default())
}

pub(super) fn row_of(head: &Head) -> Value {
    json!({ "term": head.term, "version": head.version, "signer": head.signer })
}

/// A version in the messages that carry it, the head with the first.
pub(super) fn pieces(sealed: Sealed) -> Vec<Chunk> {
    let mut head = Some(sealed.head);
    let pieces = sealed.file.chunks(PIECE);
    let piece = |bytes: &[u8]| Chunk {
        bytes: bytes.to_vec().into(),
        head: head.take(),
    };
    pieces.map(piece).collect()
}

/// Put together again; `None`: nothing came, for there is nothing newer.
pub(super) async fn joined(
    mut pieces: impl Stream<Item = Result<Chunk, Status>> + Unpin,
) -> Result<Option<Sealed>, String> {
    let (mut head, mut file) = (None, Vec::new());
    while let Some(piece) = pieces.next().await {
        let piece = piece.map_err(|why| why.message().to_owned())?;
        head = head.or(piece.head);
        file.extend_from_slice(&piece.bytes);
    }
    Ok(head.map(|head| Sealed { head, file }))
}

/// A version as it goes through a pipe to another machine, with the key of the one that gives it.
pub(super) fn as_text(sealed: &Sealed, by: Option<&key::Public>) -> Value {
    let head = STANDARD.encode(sealed.head.encode_to_vec());
    json!({ "head": head, "file": STANDARD.encode(&sealed.file), "by": by })
}

/// The same, read there.
#[must_use]
pub fn from_text(text: &Value) -> Option<Sealed> {
    let part = |of| STANDARD.decode(text.get(of)?.as_str()?).ok();
    let head = Head::decode(&*part("head")?).ok()?;
    Some(Sealed {
        head,
        file: part("file")?,
    })
}

impl Links {
    /// What this machine holds of its fleet, once it was read.
    pub(super) fn kept(&self) -> Option<Arc<Kept>> {
        self.state().kept.clone()
    }

    /// The same, or why nothing can be done yet.
    pub(super) fn kept_or(&self) -> Result<Arc<Kept>, &'static str> {
        self.kept().ok_or("this machine has no store yet")
    }

    pub(super) fn read(&self) -> Result<Kept, String> {
        let (store, held) = self.store_and_held().map_err(|trouble| said(&trouble))?;
        let own = key::own(&store.keys)?;
        let dialled = self.dialled(&own).map_err(|error| error.to_string())?;
        let book = Book::of(&held.entries, &store.keys.id);
        Ok(Kept {
            book: book.ok_or("the fleet's store does not have this machine")?,
            dialled,
            store,
            held,
            own,
        })
    }

    fn store_and_held(&self) -> Result<(Store, Held), Trouble> {
        let store = Store::of(&self.home)?;
        book::write_down(&self.home, &store)?;
        let held = store.held()?;
        Ok((store, held))
    }

    fn dialled(&self, own: &Arc<CertifiedKey>) -> Result<[Arc<ServerConfig>; 2], rustls::Error> {
        let known = Arc::clone(&self.known);
        let is_taken = move |key: &key::Public| super::locked(&known).contains(key);
        Ok([
            tls::dialled(own, &[tls::Way::Ask, tls::Way::Serve], is_taken)?,
            tls::dialled(own, &[tls::Way::Knock], |_| true)?,
        ])
    }

    /// Do `work` with the store, off the runtime, and take in what came of it.
    pub(super) async fn with_store<T: Send + 'static>(
        self: &Arc<Self>,
        router: &Arc<Router>,
        work: impl FnOnce(&Store) -> Result<T, Trouble> + Send + 'static,
    ) -> Result<T, String> {
        let kept = self.kept_or()?;
        let store = kept.store.clone();
        let done = pool::blocking(move || work(&store)).await;
        self.read_again(router).await;
        done.map_err(|trouble| said(&trouble))
    }

    /// Change the store, for the leader to pass on.
    pub(super) async fn change(
        self: &Arc<Self>,
        router: &Arc<Router>,
        changes: Vec<(Key, Option<Value>)>,
    ) -> Result<bool, String> {
        let done = self.with_store(router, move |store| store.change(|_| changes));
        done.await
    }

    /// Say which version this machine has.
    pub(super) fn say_version(&self, head: &Head) {
        self.news.say(STORE, Some(&row_of(head)));
    }
}
