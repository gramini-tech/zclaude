//! What a message of the standard holds, as blocks of a session.

use base64::Engine as _;
use serde_json::{Value, json};

use crate::agui::event::{Content, Message, Part, Source};
use crate::router::sessions::piles::kept;
use crate::session::block::Block;
use crate::session::pile::Piles;

/// What the session is told of `message`, and what of it is left out: a part that cannot be used is
/// no reason to refuse the rest.
pub(super) fn blocks(message: &Message, piles: &Piles) -> (Vec<Block>, Vec<Value>) {
    let parts = match &message.content {
        Some(Content::Parts(parts)) => parts.as_slice(),
        Some(Content::Words(words)) if !words.trim().is_empty() => {
            return (vec![Block::text(words)], Vec::new());
        }
        _ => &[],
    };
    let mut blocks = Vec::new();
    let mut left_out = Vec::new();
    for part in parts {
        match block(part, piles) {
            Ok(block) => blocks.push(block),
            Err(why) => left_out.push(json!({ "messageId": message.id, "why": why })),
        }
    }
    (blocks, left_out)
}

fn block(part: &Part, piles: &Piles) -> Result<Block, String> {
    match part {
        Part::Text { text } => Ok(Block::text(text)),
        Part::Image { source } | Part::Document { source } => picture(source, piles),
        Part::Other(_) => {
            Err("A model takes text, images and PDFs, and this is neither.".to_owned())
        }
    }
}

/// Nothing is fetched here: an address may be one that only this machine can reach.
fn picture(source: &Source, piles: &Piles) -> Result<Block, String> {
    let Source::Data { value, .. } = source else {
        return Err("Send the picture itself; addresses are not opened.".to_owned());
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(value);
    let bytes = bytes.map_err(|_| "The picture is not in base64.")?;
    let pile = kept(piles, &bytes).map_err(|error| error.message)?;
    Ok(Block::Image {
        pile,
        alt: "a picture".to_owned(),
    })
}
