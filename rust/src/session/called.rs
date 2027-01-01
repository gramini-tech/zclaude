//! What a person calls a session by: as much of what it works on, or of its id, as tells it from the
//! others.

use super::ids::SessionId;

/// As much of an id as names a session.
const ID_MIN: usize = 4;

/// A title as it is written in one word.
#[must_use]
pub fn slug(title: &str) -> String {
    let words = title.split(|c: char| !c.is_alphanumeric());
    let words: Vec<String> = words
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    words.join("-")
}

/// A session that can be named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Called {
    pub id: SessionId,
    /// What it works on, in one word.
    pub slug: String,
}

impl Called {
    #[must_use]
    pub fn of(id: SessionId, title: &str) -> Self {
        let slug = slug(title);
        Self { id, slug }
    }

    fn may_be(&self, name: &str) -> bool {
        self.slug.starts_with(name) || (name.len() >= ID_MIN && self.id.0.starts_with(name))
    }

    fn is(&self, name: &str) -> bool {
        self.slug == name || self.id.0 == name
    }
}

/// Those of `all` that `name` may mean; one that is called exactly so is the only one.
pub fn meant<'a, T>(all: &'a [T], of: impl Fn(&T) -> &Called, name: &str) -> Vec<&'a T> {
    let exact: Vec<&T> = all.iter().filter(|one| of(one).is(name)).collect();
    if exact.len() == 1 {
        return exact;
    }
    all.iter().filter(|one| of(one).may_be(name)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_meant_by_its_work_or_its_id_as_far_as_that_tells_it_from_the_others() {
        let all = [
            ("aaaa1", "Read dates"),
            ("aaaa2", "Read dates, again"),
            ("bbbb1", "Übersetze alles"),
        ];
        let all = all.map(|(id, title)| Called::of(id.into(), title));
        let ids = |name: &str| -> Vec<String> {
            let found = meant(&all, |one| one, name);
            found.iter().map(|one| one.id.0.clone()).collect()
        };
        assert_eq!(ids("read-dates"), ["aaaa1"], "exactly that one");
        assert_eq!(ids("read"), ["aaaa1", "aaaa2"]);
        assert_eq!(ids("übersetze"), ["bbbb1"]);
        assert_eq!(ids("aaaa2"), ["aaaa2"]);
        assert!(ids("bbb").is_empty(), "too short for an id");
    }
}
