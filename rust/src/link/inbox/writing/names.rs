//! Whom the person calls by name in a message to a group: `@all`, or as much of what an agent
//! works on, or of the id of its session, as tells it from the others.

use super::wrong;
use crate::inbox::chat::Chat;
use crate::inbox::post::{Post, RoomId};
use crate::inbox::room::Room;
use crate::model::api::ApiError;
use crate::session::ids::SessionId;

/// Everybody in the group.
const ALL: &str = "all";
/// As much of an id as names a session.
const ID_MIN: usize = 4;

/// A title as it is written behind an `@`.
fn slug(title: &str) -> String {
    let words = title.split(|c: char| !c.is_alphanumeric());
    let words: Vec<String> = words
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    words.join("-")
}

/// The names in `text`, without their `@`.
fn called(text: &str) -> impl Iterator<Item = String> {
    let names = text.split_whitespace().filter_map(|word| {
        let word = word.trim_start_matches(['(', '"', '\'', '*']);
        let name = word.strip_prefix('@')?;
        Some(name.trim_end_matches(|c: char| !c.is_alphanumeric()))
    });
    names.filter(|name| !name.is_empty()).map(str::to_lowercase)
}

/// A session of the group, and what it works on.
type Member = (SessionId, String);

fn is_called(name: &str, (id, slug): &Member) -> bool {
    slug.starts_with(name) || (name.len() >= ID_MIN && id.0.starts_with(name))
}

/// The members that `text` names. A name that nobody has is a file, or somebody else.
fn named(text: &str, members: &[Member]) -> Result<Vec<SessionId>, String> {
    let mut all: Vec<SessionId> = Vec::new();
    for name in called(text) {
        let fits = members
            .iter()
            .filter(|member| name == ALL || is_called(&name, member));
        let exact = members.iter().find(|(_, slug)| *slug == name);
        let fits: Vec<&Member> = exact.map_or_else(|| fits.collect(), |one| vec![one]);
        if fits.len() > 1 && name != ALL {
            let names: Vec<String> = fits.iter().map(|(_, slug)| format!("@{slug}")).collect();
            return Err(format!("@{name} may be {}.", names.join(" or ")));
        }
        let new = fits.into_iter().map(|(id, _)| id.clone());
        let new: Vec<SessionId> = new.filter(|id| !all.contains(id)).collect();
        all.extend(new);
    }
    Ok(all)
}

/// `post`, to those whom its words name, where it is for a group and names nobody by id.
pub(super) fn addressed(post: Post, chat: &Chat) -> Result<Post, ApiError> {
    if !post.room.is_group() || !post.to.is_empty() {
        return Ok(post);
    }
    let members = chat.room(&post.room, |room| room.kept().members);
    let members = members.unwrap_or_default().into_iter().map(|id| {
        let title = chat.room(&RoomId(id.0.clone()), Room::title);
        (id, slug(&title.unwrap_or_default()))
    });
    let members: Vec<Member> = members.collect();
    let to = named(&post.say(), &members).map_err(|why| wrong(&why))?;
    Ok(Post { to, ..post })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_as_much_of_it_as_tells_one_from_the_others() {
        let member = |id: &str, title: &str| (SessionId::from(id), slug(title));
        let members = [
            member("a1b2c3", "Parser: read dates"),
            member("d4e5f6", "Parser"),
            member("77aa88", "Draw the map"),
        ];
        let named = |text: &str| {
            let ids = named(text, &members).map(|all| {
                let ids: Vec<String> = all.into_iter().map(|id| id.0).collect();
                ids.join(" ")
            });
            ids.unwrap_or_else(|why| why)
        };
        assert_eq!(named("How far are you?"), "");
        assert_eq!(named("(@draw, how far?) and @a1b2: go"), "77aa88 a1b2c3");
        assert_eq!(named("@parser go on"), "d4e5f6", "the whole name");
        assert_eq!(
            named("@pars go on"),
            "@pars may be @parser-read-dates or @parser."
        );
        assert_eq!(named("@all stop, also @draw"), "a1b2c3 d4e5f6 77aa88");
        assert_eq!(named("see @src/dates.rs#L3 and mail bob@lab"), "");
    }
}
