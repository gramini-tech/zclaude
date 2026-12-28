//! That there is more in an item than its brief says: whoever works on it has more time and thinks
//! harder, once, without asking anybody.

use super::{item_of, judged};
use crate::model::effort::Effort;
use crate::native::opinion::Work;
use crate::native::tools::{Cx, resolve};
use crate::session::list::{Changed, Item, short};
use crate::session::options::Chosen;
use crate::session::reading::{Reading as _, live};

/// With `why` on record: one level more, and twice the time.
#[must_use]
pub fn raised(item: &Item, now: Effort, why: &str) -> Changed {
    let now = item.add.effort.unwrap_or(now).max(now);
    Changed {
        effort: Some(now.more()),
        within_min: Some(twice(item.within_ms())),
        more: Some(short(why)),
        ..Changed::default()
    }
}

/// Twice as long, in minutes.
fn twice(ms: u64) -> u32 {
    u32::try_from(ms / 60_000 * 2).unwrap_or(u32::MAX)
}

/// What the item is given for `found`, which has to name what shows it.
pub(super) async fn granted(item: &str, found: &str, cx: &Cx) -> Result<Changed, String> {
    let item = may_have_more(item, cx)?;
    is_shown(found, cx).await?;
    Ok(raised(&item, effort_now(cx).await, found.trim()))
}

/// The item, unless it is given nothing whatever was found.
fn may_have_more(item: &str, cx: &Cx) -> Result<Item, String> {
    if cx.journal.opened().parent.is_none() {
        return Err("Nobody leads you, so nobody has to grant it: `set` its `within`. How hard you think is the user's to say.".to_owned());
    }
    let item = item_of(cx, item)?;
    if item.raises > 0 {
        return Err(format!(
            "{} had more once. `ask` whoever leads you: say what you found and what is left.",
            item.id
        ));
    }
    Ok(item)
}

async fn is_shown(found: &str, cx: &Cx) -> Result<(), String> {
    let names = found.to_owned();
    let look = cx.blocking(move |cx| judged(cx, |work| Ok(is_there(&names, work, cx))));
    let is_there = look.await?;
    is_there.then_some(()).ok_or_else(|| {
        "Name in `more` the file, or the output by its number (#12), that shows it.".to_owned()
    })
}

/// How hard this session thinks now: as it is set, else as the person's settings have it.
async fn effort_now(cx: &Cx) -> Effort {
    let mut chosen = Chosen::default();
    for event in live(&cx.journal.history().await.unwrap_or_default()) {
        chosen.take(event);
    }
    let set = chosen.effort.as_deref().and_then(Effort::parse);
    set.or(cx.gate.laws().effort).unwrap_or_default()
}

/// Whether `found` names something that is there: a file, with or without a line, or an output.
fn is_there(found: &str, work: &Work<'_>, cx: &Cx) -> bool {
    let is_around = |c: char| c.is_whitespace() || "`'\"(),;".contains(c);
    let mut names = found.split(is_around).filter(|name| !name.is_empty());
    names.any(|name| {
        let name = name.trim_end_matches(['.', ':']);
        let path = name.split(':').next().unwrap_or(name);
        (name.starts_with('#') && work.find(name).is_some())
            || (path.contains(['.', '/']) && resolve(&cx.cwd, path).is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::list::Added;

    #[tokio::test]
    async fn only_whoever_is_led_asks_for_more() {
        let (_dir, cx) = crate::native::tools::testkit::cx();
        let said = granted("i1", "src/a.rs calls itself", &cx).await;
        assert!(said.unwrap_err().starts_with("Nobody leads you"));
    }

    #[tokio::test]
    async fn what_was_found_has_to_be_there() {
        let (_dir, cx) = crate::native::tools::testkit::cx();
        std::fs::write(cx.cwd.join("a.rs"), "").unwrap();
        let is = |found: &str| judged(&cx, |work| Ok(is_there(found, work, &cx))).unwrap();
        assert!(is("`a.rs:12` calls itself"));
        assert!(is("the loop in a.rs."));
        assert!(!is("b.rs calls itself"));
        assert!(!is("it is harder, see #99"));
    }

    #[tokio::test]
    async fn more_is_one_level_and_twice_the_time() {
        let (_dir, cx) = crate::native::tools::testkit::cx();
        let added = Added {
            within_min: Some(20),
            effort: Some(Effort::Low),
            ..Added::new("the lexer")
        };
        let id = cx.journal.put(added, None).unwrap();
        let item = cx.journal.list(|list| list.get(&id).unwrap().clone());
        let set = raised(&item, Effort::Medium, "two grammars");
        assert_eq!((set.effort, set.within_min), (Some(Effort::High), Some(40)));
    }
}
