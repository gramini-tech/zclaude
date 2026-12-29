//! Which paths a few letters may mean, and in which order.

/// How many are offered at once.
const OFFERED: usize = 8;

/// Whether the letters of `like` stand in `path` in their order.
fn is_spread(path: &str, like: &str) -> bool {
    let mut letters = path.chars();
    like.chars().all(|c| letters.any(|letter| letter == c))
}

/// How well `path` fits what is typed: the lower the better, `None` where it does not.
fn fit(path: &str, like: &str) -> Option<(usize, usize)> {
    let path = path.to_lowercase();
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let ways = [
        name == like,
        name.starts_with(like),
        path.starts_with(like),
        name.contains(like),
        path.contains(like),
        is_spread(&path, like),
    ];
    let way = ways.iter().position(|fits| *fits)?;
    Some((way, path.len()))
}

/// The likeliest first.
pub(super) fn best<'a>(paths: &'a [String], like: &str) -> Vec<&'a str> {
    let like = like.to_lowercase();
    let fits = paths
        .iter()
        .filter_map(|path| Some((fit(path, &like)?, path.as_str())));
    let mut fits: Vec<_> = fits.collect();
    fits.sort_unstable();
    fits.truncate(OFFERED);
    fits.into_iter().map(|(_, path)| path).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_comes_before_a_path_and_a_path_before_scattered_letters() {
        let paths = [
            "docs/maintain.md",
            "src/main.rs",
            "main/",
            "src/domain/a.rs",
            "make/fast.rs",
        ];
        let paths = paths.map(str::to_owned);
        let all = [
            "main/",
            "src/main.rs",
            "docs/maintain.md",
            "src/domain/a.rs",
        ];
        assert_eq!(best(&paths, "main"), all);
        assert_eq!(best(&paths, "SRC/M"), ["src/main.rs", "src/domain/a.rs"]);
        assert_eq!(best(&paths, "mkfs"), ["make/fast.rs"]);
        assert_eq!(best(&paths, "").first(), Some(&"main/"));
        assert_eq!(best(&paths, "zzz"), Vec::<&str>::new());
    }
}
