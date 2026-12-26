//! The sign-in of a page that was opened by a link. Nothing of it is kept: its name says until
//! when it is good and is signed with the router's own token, so a daemon that starts again, as
//! it does with every update, still knows the pages that are open.

use crate::model::cipher;
use crate::model::paths::hex;
use crate::router::control::same;

/// How long a page stays signed in.
pub const LASTS_MS: u64 = 12 * 60 * 60 * 1000;

fn mac(token: &str, what: &str, words: &str) -> String {
    let said = [what.as_bytes(), b" ", words.as_bytes()].concat();
    hex(&cipher::mac(token.as_bytes(), &said))
}

/// The value a page's writes carry in a header, which only the page itself can read.
fn csrf(token: &str, id: &str) -> String {
    mac(token, "cdeck page write", id)
}

/// A new page's name and the value for its writes; `nonce` tells two pages of one moment apart.
#[must_use]
pub fn new(token: &str, now_ms: u64, nonce: &str) -> (String, String) {
    let said = format!("{}.{nonce}", now_ms + LASTS_MS);
    let id = format!("{said}.{}", mac(token, "cdeck page", &said));
    let write = csrf(token, &id);
    (id, write)
}

/// The value for the writes of page `id`; `None` for one this daemon's token never signed, or
/// whose time is over.
#[must_use]
pub fn known(token: &str, id: &str, now_ms: u64) -> Option<String> {
    let (said, signature) = id.rsplit_once('.')?;
    let until: u64 = said.split_once('.')?.0.parse().ok()?;
    let is_ours = !token.is_empty() && same(&mac(token, "cdeck page", said), signature);
    (is_ours && until > now_ms).then(|| csrf(token, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_known_until_its_time_is_over_and_only_by_the_token_that_signed_it() {
        let (id, write) = new("token", 1_000, "n");
        assert_eq!(known("token", &id, 1_000).as_deref(), Some(write.as_str()));
        assert_eq!(known("token", &id, 1_000 + LASTS_MS), None, "over");
        assert_eq!(known("another", &id, 1_000), None);
        assert_eq!(
            known("", &new("", 1_000, "n").0, 1_000),
            None,
            "no token signs nothing"
        );
        let later = id.replacen(&(1_000 + LASTS_MS).to_string(), "99999999999999", 1);
        assert_ne!(later, id);
        assert_eq!(
            known("token", &later, 1_000),
            None,
            "nobody makes it last longer"
        );
        assert_ne!(new("token", 1_000, "m").1, write, "each page has its own");
        for odd in ["", ".", "a.b", "1.n.", "9999999999999.n.00"] {
            assert_eq!(known("token", odd, 1_000), None, "{odd}");
        }
    }
}
