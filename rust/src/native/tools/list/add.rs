//! Items that are put on the list, or given to a child.

use futures_util::{StreamExt as _, stream};
use serde_json::json;

use super::Said;
use super::input::{Add, New};
use super::meant::meant;
use super::place::placed;
use super::product;
use crate::model::kinds::Kind;
use crate::native::crew;
use crate::native::gate::hooks::LISTED;
use crate::native::tools::Cx;
use crate::session::ids::ItemId;
use crate::session::list::{Added, Changed, LEAD, ListChange};

/// What came of one: its line, the item where one is new, and what that needs and is not there yet.
#[derive(Default)]
struct Put {
    line: String,
    id: Option<ItemId>,
    needs: Vec<ItemId>,
}

impl Put {
    fn said(line: String) -> Self {
        Self {
            line,
            ..Self::default()
        }
    }

    /// Why it cannot need what it does, now that all are there.
    fn against(&self, cx: &Cx) -> Option<String> {
        let id = self.id.as_ref().filter(|_| !self.needs.is_empty())?;
        let set = Changed {
            needs: Some(self.needs.clone()),
            ..Changed::default()
        };
        let said = cx.journal.say_of(id, ListChange::Set(set), None);
        said.err().map(|why| why.to_string())
    }
}

pub(super) async fn all(new: Vec<Add>, cx: &Cx) -> Vec<Said> {
    let new = product::in_order(new, cx);
    let put = stream::iter(new).then(|new| added(new, cx));
    let put: Vec<Result<Put, String>> = put.collect().await;
    // One may need another that comes after it.
    let against = put.iter().flatten().filter_map(|one| one.against(cx));
    let against: Vec<Said> = against.map(Err).collect();
    let said = put.into_iter().map(|one| one.map(|one| one.line));
    said.chain(against).collect()
}

async fn added(new: New, cx: &Cx) -> Result<Put, String> {
    let to = new.to.clone();
    let (added, note) = cx.blocking(move |cx| meant(new, cx)).await?;
    let about =
        || json!({ "task_id": "", "task_subject": added.text, "task_description": added.words });
    let heard = cx.gate.told(LISTED, "", about, cx).await;
    if heard.denies() {
        let (text, why) = (&added.text, heard.reason);
        return Err(format!(
            "\"{text}\" is not listed: a hook refused it: {why}"
        ));
    }
    let is_childs = cx.journal.opened().parent.is_some();
    let (added, hint) = placed(added, to.is_none() && !is_childs, cx).await;
    let note = note + &hint;
    match to.as_deref() {
        Some(LEAD) if is_childs => handed_up(added, cx),
        None | Some(LEAD) => put(added, &note, cx),
        Some(to) => given(added, to, &note, cx).await,
    }
}

async fn given(added: Added, to: &str, note: &str, cx: &Cx) -> Result<Put, String> {
    let child = crew::known(to, cx)?;
    product::is_settled_for(added.waits_for_product(), cx)?;
    crew::give(cx, &child, product::with_frame(added, cx)).await?;
    Ok(Put::said(format!("Given to {to}.{note}")))
}

/// Something that this child has found and whoever leads places.
fn handed_up(added: Added, cx: &Cx) -> Result<Put, String> {
    let put = on_list(added, cx)?;
    let Some(id) = &put.id else {
        return Ok(put);
    };
    let give = ListChange::Give {
        to: LEAD.to_owned(),
    };
    let given = cx.journal.say_of(id, give, None);
    given.map_err(|why| why.to_string())?;
    Ok(Put::said(format!("{id} is with whoever leads you.")))
}

fn put(added: Added, note: &str, cx: &Cx) -> Result<Put, String> {
    let mut put = on_list(added, cx)?;
    put.line += put.id.as_ref().map_or("", |_| note);
    Ok(put)
}

fn on_list(mut added: Added, cx: &Cx) -> Result<Put, String> {
    let is_product = added.kind == Some(Kind::Product);
    let (twin, has_all) = cx.journal.list(|list| {
        let mut open = list.items().iter().filter(|item| item.is_open());
        let twin = open.find(|item| item.text() == added.text);
        let twin = twin.or_else(|| list.product().filter(|one| is_product && one.is_open()));
        let has_all = added.needs.iter().all(|need| list.get(need).is_some());
        (twin.map(|item| item.id.clone()), has_all)
    });
    if let Some(id) = twin {
        return Ok(Put::said(format!("Already open as {id}.")));
    }
    let needs = if has_all {
        Vec::new()
    } else {
        std::mem::take(&mut added.needs)
    };
    let id = cx.journal.put(added, None).map_err(|why| why.to_string())?;
    Ok(Put {
        line: format!("{id} added."),
        id: Some(id),
        needs,
    })
}
