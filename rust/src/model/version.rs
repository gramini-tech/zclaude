//! Which of two versions of a program is the newer one.

use std::cmp::Ordering;

/// A version as `compare` reads it: the numeric parts (`v1.2.3` is `[1, 2, 3]`) and
/// the pre-release identifiers (`1.2.3-rc.2+build` is `["rc", "2"]`; build metadata is ignored).
struct Version<'a> {
    numbers: Vec<u64>,
    pre: Vec<&'a str>,
}

fn version(text: &str) -> Version<'_> {
    let text = text.trim().trim_start_matches('v');
    let (core, rest) = text.split_once(['-', '+']).unwrap_or((text, ""));
    // The separator is not in `rest`: a `-` in the text starts a pre-release (up to any `+`),
    // a `+` alone starts build metadata.
    let pre = if text.as_bytes().get(core.len()) == Some(&b'-') {
        rest.split('+').next().unwrap_or("")
    } else {
        ""
    };
    Version {
        numbers: core.split('.').map(|p| p.parse().unwrap_or(0)).collect(),
        pre: pre.split('.').filter(|p| !p.is_empty()).collect(),
    }
}

fn identifier(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        // Numeric identifiers compare as numbers and rank below alphanumeric ones (semver 11.4).
        (Ok(x), Ok(y)) => x.cmp(&y),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

/// `Greater` when `a` is the newer version, in semver order: numbers first, then a
/// pre-release, which is older than the release of the same numbers (`0.7.0-rc.1` is older
/// than `0.7.0`, and `0.8.0-rc.1` than `0.8.0`, but newer than `0.7.9`).
#[must_use]
pub fn compare(a: &str, b: &str) -> Ordering {
    let (x, y) = (version(a), version(b));
    (0..x.numbers.len().max(y.numbers.len()))
        .map(|i| {
            x.numbers
                .get(i)
                .unwrap_or(&0)
                .cmp(y.numbers.get(i).unwrap_or(&0))
        })
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
        .then_with(|| match (x.pre.is_empty(), y.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => x
                .pre
                .iter()
                .zip(&y.pre)
                .map(|(a, b)| identifier(a, b))
                .find(|o| o.is_ne())
                .unwrap_or_else(|| x.pre.len().cmp(&y.pre.len())),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_their_numbers() {
        assert_eq!(compare("0.7.0", "0.6.9"), Ordering::Greater);
        assert_eq!(compare("v1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare("0.10.0", "0.9.0"), Ordering::Greater);
        assert_eq!(compare("0.1.0", "0.2.0"), Ordering::Less);
    }

    #[test]
    fn a_prerelease_is_older_than_its_release_and_ordered_among_its_own() {
        assert_eq!(compare("0.7.0", "0.7.0-rc.1"), Ordering::Greater);
        assert_eq!(compare("0.7.0-rc.2", "0.7.0-rc.1"), Ordering::Greater);
        assert_eq!(compare("0.7.0-rc.1", "0.7.0-rc.1+build.5"), Ordering::Equal);
        assert_eq!(compare("0.7.0+build.5", "0.7.0"), Ordering::Equal);
        assert_eq!(compare("0.8.0-rc.1", "0.7.9"), Ordering::Greater);
        assert_eq!(compare("1.0.0-alpha", "1.0.0-alpha.1"), Ordering::Less);
        assert_eq!(compare("1.0.0-alpha.1", "1.0.0-beta.2"), Ordering::Less);
        assert_eq!(compare("1.0.0-1", "1.0.0-alpha"), Ordering::Less);
        assert_eq!(compare("v0.7.0-rc.1", "0.7.0"), Ordering::Less);
    }
}
