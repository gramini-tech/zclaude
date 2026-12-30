//! What an item that the model adds is, from the few words it gives.

use super::input::New;
use super::quote::speaker_of;
use super::{effort_of, named, prose, rank_of};
use crate::model::kinds::Kind;
use crate::native::tools::Cx;
use crate::session::ids::ItemId;
use crate::session::list::{Added, How, List};

/// What is wanted holds up every change, so nobody is waited for.
const NO_JUDGE: &str = " Without its check: `Success:` says how it is shown, and only a command can be more. What the user has to decide you `ask`.";

/// The check that `new` names, and what there is to say where it is left out: the item is taken
/// without one, as another is soon said.
fn check_of(new: &New) -> (Option<How>, String) {
    let is_product = new.kind.as_deref().and_then(Kind::parse) == Some(Kind::Product);
    match prose::check_in(new.check.as_deref()) {
        Ok(Some(How::User | How::Reader)) if is_product => (None, NO_JUDGE.to_owned()),
        Ok(check) => (check, String::new()),
        Err(why) => (None, format!(" Without its check: {why}")),
    }
}

/// The item that is meant, and what there is to say of how it was read.
pub(super) fn meant(new: New, cx: &Cx) -> Result<(Added, String), String> {
    let text = new.text.trim().to_owned();
    if text.is_empty() {
        return Err("An item needs a text.".to_owned());
    }
    let (check, no_check) = check_of(&new);
    let check = check.or_else(|| text.ends_with('?').then_some(How::Answer));
    let found: Option<ItemId> = new.found.as_deref().map(|id| id.trim().into());
    let kind = kind_of(new.kind.as_deref(), found.as_ref(), cx)?;
    let (words, note) = quoted(new.words, cx)?;
    let added = Added {
        kind: Some(kind),
        words,
        rank: rank_of(new.rank)?.unwrap_or_default(),
        check,
        within_min: new.within.filter(|within| *within > 0),
        effort: effort_of(new.effort.as_deref())?,
        needs: new.needs.iter().map(|id| id.trim().into()).collect(),
        found,
        paths: new.paths,
        ..Added::new(text)
    };
    Ok((added, note + &no_check))
}

/// The words that the item answers, or what there is to say where the user did not write them.
fn quoted(words: Option<String>, cx: &Cx) -> Result<(Option<String>, String), String> {
    let words = words.filter(|words| !words.trim().is_empty());
    match words {
        Some(quote) if speaker_of(cx, &quote)?.is_none() => {
            let note = format!(" Without its words: the user did not write {quote:?}.");
            Ok((None, note))
        }
        words => Ok((words, String::new())),
    }
}

/// The kind that is named, else that of the item whose work brought this up.
fn kind_of(word: Option<&str>, found: Option<&ItemId>, cx: &Cx) -> Result<Kind, String> {
    if let Some(word) = word {
        return named(word);
    }
    let of = |list: &List| list.get(found?).and_then(|item| item.add.kind);
    Ok(cx.journal.list(of).unwrap_or(Kind::Development))
}
