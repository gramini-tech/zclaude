//! The pictures and files of the chat. A machine keeps those that its sessions sent, that were
//! written on it, and that somebody opened on it; every other one is asked of who has it, or comes
//! out of the owner's account at Google.

use std::path::Path;
use std::sync::Arc;

use http::Request;
use http::Response;
use hyper::body::Incoming;
use serde_json::{Value, json};

use super::calls::one;
use crate::inbox::chat::Chat;
use crate::inbox::post::{PostId, What};
use crate::link::Links;
use crate::link::parcel::Packed;
use crate::model::api::{ApiError, Reply};
use crate::model::pool;
use crate::native::files::differs;
use crate::router::server::Body;
use crate::router::sessions::piles::opened;
use crate::session::block::Block;
use crate::session::ids::{PileId, SessionId};
use crate::session::log;
use crate::session::pile::Piles;

/// Have all of `named` that is in `from` in `to` as well; whether that is all.
pub(super) fn shares(from: &Piles, to: &Piles, named: &[PileId]) -> bool {
    let share = |pile: &PileId| {
        let shared = to.share(from, pile);
        let shared =
            shared.inspect_err(|error| tracing::warn!(%pile, %error, "a file is not shared"));
        shared.is_ok()
    };
    // Each is tried, also after one that failed.
    named.iter().map(share).filter(|is_there| !is_there).count() == 0
}

/// The content that `blocks` name.
pub(in crate::link) fn named(blocks: &[Block]) -> Vec<PileId> {
    let all = blocks.iter().flat_map(Block::piles);
    all.filter(|pile| pile.sum().is_some()).cloned().collect()
}

/// What is in the plan `id`.
fn plan_of(chat: &Chat, id: &PostId) -> Result<Option<PileId>, ApiError> {
    match one(chat, id)?.what {
        What::Paper { pile, .. } => Ok(Some(pile)),
        _ => Err(ApiError::invalid("That is no plan.")),
    }
}

/// What was in the version before it, where there was one.
fn before(chat: &Chat, id: &PostId) -> Result<Option<PileId>, ApiError> {
    match one(chat, id)?.what {
        What::Paper {
            before: Some(before),
            ..
        } => plan_of(chat, &before),
        _ => Ok(None),
    }
}

fn is_there(piles: &Piles, pile: &PileId) -> bool {
    piles.path(pile).is_some_and(|path| path.is_file())
}

impl Links {
    /// Get `pile` into this machine's copy of the chat; whether it is there.
    async fn gets_file(&self, chat: &Chat, pile: &PileId) -> bool {
        self.finds_file(chat, pile).await || self.fetches_file(chat, pile).await
    }

    /// The same without Google.
    pub(super) async fn finds_file(&self, chat: &Chat, pile: &PileId) -> bool {
        let (piles, of) = (chat.piles(), pile.clone());
        if pool::blocking(move || is_there(&piles, &of)).await {
            return true;
        }
        let Some(one) = Packed::pile(pile) else {
            return false;
        };
        let piles = chat.piles();
        for machine in self.up() {
            let one = std::slice::from_ref(&one);
            match self.lays(&machine, one, piles.folder()).await {
                Ok(()) => return true,
                Err(why) => tracing::debug!(%machine, %why, "it is not there"),
            }
        }
        false
    }

    /// Lay what `content` names into the session `id`, which is to read it; whether all of it is there.
    pub(super) async fn gives_files(
        &self,
        chat: &Arc<Chat>,
        id: &SessionId,
        content: &[Block],
    ) -> bool {
        let named = named(content);
        for pile in &named {
            if !self.gets_file(chat, pile).await {
                return false;
            }
        }
        let Ok(dir) = log::dir_of(&self.home, id) else {
            return false;
        };
        let from = chat.piles();
        pool::blocking(move || shares(&from, &Piles::of(&dir), &named)).await
    }

    /// A file of the chat as a browser takes it.
    pub(super) async fn opens_file(
        &self,
        chat: &Chat,
        pile: PileId,
        request: &Request<Incoming>,
    ) -> Response<Body> {
        self.gets_file(chat, &pile).await;
        opened(chat.piles(), pile, request).await
    }

    /// The lines in which the plan `of` differs from the version before it.
    pub(super) async fn changes_of(&self, chat: &Arc<Chat>, of: &PostId) -> Reply {
        let versions = [plan_of(chat, of)?, before(chat, of)?];
        for pile in versions.iter().flatten() {
            if !self.gets_file(chat, pile).await {
                return Err(ApiError::not_found(
                    "No machine that is up has that version.",
                ));
            }
        }
        let piles = chat.piles();
        pool::blocking(move || {
            let text = |pile: &Option<PileId>| pile.as_ref().map(|pile| piles.text(pile));
            let [now, before] = versions.each_ref().map(|pile| text(pile).transpose());
            let (now, before) = (now?.unwrap_or_default(), before?.unwrap_or_default());
            let lines = differs(&before, &now).into_iter().map(|line| {
                let text = line.text.trim_end_matches('\n');
                json!({ "line": line.line, "is_new": line.is_new, "text": text })
            });
            Ok(json!({ "lines": lines.collect::<Vec<Value>>() }))
        })
        .await
    }

    /// Where the file of the chat lies here whose hash begins with `sum`.
    pub(in crate::link) fn file_of(&self, sum: &str) -> Option<std::path::PathBuf> {
        let pile = PileId(format!("h{sum}"));
        let path = self.inbox()?.piles().path(&pile)?;
        Path::is_file(&path).then_some(path)
    }
}
