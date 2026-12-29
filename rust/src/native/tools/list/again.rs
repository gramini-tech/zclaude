//! What is said once more of an item that stands so already. Nothing is wrong with that, so it is no
//! refusal, which would have the model try again.

use super::input::{Claim, Verdict};
use super::{Said, change, done, item_of};
use crate::native::tools::Cx;
use crate::session::list::{Item, Stage};

fn stands(item: &Item) -> String {
    format!("{} is {} already.", item.id, item.stage.word())
}

pub(super) async fn verify(verdict: Verdict, cx: &Cx) -> Said {
    let item = item_of(cx, &verdict.item)?;
    if verdict.ok && item.stage == Stage::Verified {
        Ok(stands(&item))
    } else {
        change::verify(verdict, cx).await
    }
}

pub(super) async fn done(claim: Claim, cx: &Cx) -> Said {
    let (Claim::Item(name) | Claim::Shown { item: name, .. }) = &claim;
    let item = item_of(cx, name)?;
    let is_own = item.id.parts().is_none();
    if is_own && matches!(item.stage, Stage::Complete | Stage::Verified) {
        Ok(stands(&item))
    } else {
        done::done(claim, cx).await
    }
}
