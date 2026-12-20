//! The order Node lists profiles in: `localeCompare` on the name (listRegistered).

/// Where a character sorts under the collation `localeCompare` uses for ASCII
/// names: punctuation, then digits, then letters, case ignored.
fn collation_rank(c: char) -> (u8, char) {
    match c {
        c if c.is_ascii_alphabetic() => (2, c.to_ascii_lowercase()),
        c if c.is_ascii_digit() => (1, c),
        c => (0, c),
    }
}

/// Node's `a.localeCompare(b)` for profile names: by letters first, a lowercase
/// letter before its capital only when the names are otherwise the same.
pub(crate) fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |s: &str| s.chars().map(collation_rank).collect::<Vec<_>>();
    key(a).cmp(&key(b)).then_with(|| b.cmp(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_as_locale_compare_sorts_them() {
        let mut names = vec!["work", "Home", "2", "ml", "a-b", "ab", "Work"];
        names.sort_by(|a, b| locale_compare(a, b));
        assert_eq!(names, ["2", "a-b", "ab", "Home", "ml", "work", "Work"]);
    }
}
