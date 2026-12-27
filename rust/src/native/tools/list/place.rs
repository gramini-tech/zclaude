//! Where work of a kind is done, and how long it usually takes.

use serde_json::json;

use super::judged;
use crate::model::kinds::Kind;
use crate::model::roles::Role;
use crate::native::facts;
use crate::native::opinion::Work;
use crate::native::team::places::Place;
use crate::native::tools::Cx;
use crate::session::event::Body;
use crate::session::list::Added;

/// With the usual time of its kind; and, where it is `free` to go to a child, what that would be.
pub(super) async fn placed(mut added: Added, is_free: bool, cx: &Cx) -> (Added, String) {
    let places = cx.team.places(&cx.journal.opened().id).await;
    let place = places.as_deref().zip(added.kind);
    let place = place.and_then(|(places, kind)| Some((kind, places.get(&kind)?)));
    let usual = place.and_then(|(_, place)| place.usual_min);
    added.within_min = added.within_min.or(usual);
    let hint = match place.filter(|_| is_free) {
        Some((kind, place)) => where_it_goes(kind, place, cx).await,
        None => None,
    };
    (added, hint.unwrap_or_default())
}

/// Where a child would do this, told once for each kind that does not belong to whoever leads.
async fn where_it_goes(kind: Kind, place: &Place, cx: &Cx) -> Option<String> {
    let key = format!("goes.{kind}");
    let of = key.clone();
    let was_told = move |work: &Work<'_>| {
        let mut told = work.events.iter();
        Ok(told.any(|event| matches!(&event.body, Body::Told { key, .. } if *key == of)))
    };
    let was_told = cx.blocking(move |cx| judged(cx, was_told)).await;
    let is_new = was_told == Ok(false) && place.role != Role::Master.as_str();
    let told = facts::tell(&key, json!(place), String::new(), None);
    is_new.then(|| cx.journal.append(told).ok()).flatten()?;
    Some(format!(
        " A child for {kind} starts at {} on a {} account.",
        place.tier, place.role
    ))
}
