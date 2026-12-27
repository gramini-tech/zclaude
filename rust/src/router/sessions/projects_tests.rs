use super::*;

pub(crate) fn git_in(at: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(at)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn origin(url: &str, branch: Option<&str>) -> Origin {
    Origin {
        url: url.into(),
        branch: branch.map(Into::into),
    }
}

#[test]
fn one_repository_has_one_key_however_its_address_is_written() {
    let key = origin("https://Example.com/a/shop.git", None).key();
    assert_eq!(key, "example.com/a/shop");
    for url in [
        "git@example.com:a/shop.git",
        "ssh://git@example.com:22/a/shop",
        "https://example.com/a/shop/",
        "https://me:secret@example.com/a/shop.git",
    ] {
        assert_eq!(origin(url, None).key(), key, "{url}");
    }
    for url in ["git@example.com:b/shop.git", "https://other.com/a/shop"] {
        assert_ne!(origin(url, None).key(), key, "{url}");
    }
}

#[test]
fn a_login_in_an_address_stays_here_and_an_address_that_runs_something_is_refused() {
    let bare = without_login("https://me:secret@example.com/a/shop.git");
    assert_eq!(bare, "https://example.com/a/shop.git");
    let ssh = "ssh://git@example.com/a/shop.git";
    assert_eq!(without_login(ssh), ssh);
    for url in ["git@example.com:a/b", "https://example.com/a", ssh] {
        assert!(is_address(url), "{url}");
    }
    for url in [
        "ext::sh -c id",
        "--upload-pack=id",
        "fd::7",
        "/tmp/x",
        "C:\\x",
        "https://a\nb",
        "",
    ] {
        assert!(!is_address(url), "{url:?}");
    }
}

/// A repository with one commit on `main` and its remote, both under `dir`.
pub(crate) fn repository(dir: &Path) -> String {
    let remote = dir.join("remote.git");
    std::fs::create_dir_all(&remote).unwrap();
    git_in(&remote, &["init", "--quiet", "--bare", "-b", "main"]);
    let shop = dir.join("work/shop");
    std::fs::create_dir_all(shop.join("web")).unwrap();
    git_in(&shop, &["init", "--quiet", "-b", "main"]);
    std::fs::write(shop.join("web/a.txt"), "x").unwrap();
    git_in(&shop, &["add", "."]);
    git_in(&shop, &["commit", "--quiet", "-m", "one"]);
    let url = format!("file://{}", remote.to_string_lossy());
    git_in(&shop, &["remote", "add", "origin", &url]);
    git_in(&shop, &["push", "--quiet", "origin", "main"]);
    url
}

#[cfg(unix)]
#[test]
fn a_project_is_told_by_its_remote_and_cloned_where_it_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let url = repository(dir.path());
    let env = Env::from_pairs([("HOME", dir.path().to_str().unwrap())]);
    let shop = whole(&env, Path::new("~/work/shop"));
    let web = of(&shop.join("web"), &env).unwrap();
    assert_eq!(web.home.as_deref(), Some("~/work/shop/web"));
    assert_eq!(
        (web.within.as_str(), web.root().as_str()),
        ("web", "~/work/shop")
    );
    assert_eq!(web.from, Some(origin(&url, Some("main"))));
    assert_eq!(of(&dir.path().join("work/none"), &env), None);
    let login = "https://me:secret@example.com/a/shop";
    git_in(&shop, &["remote", "set-url", "origin", login]);
    let told = of(&shop, &env).unwrap().from.unwrap().url;
    assert_eq!(told, "https://example.com/a/shop");
    git_in(&shop, &["remote", "set-url", "origin", &url]);

    assert_eq!(only_here(&shop), None);
    std::fs::write(shop.join("b.txt"), "y").unwrap();
    git_in(&shop, &["add", "."]);
    git_in(&shop, &["commit", "--quiet", "-m", "two"]);
    std::fs::write(shop.join("c.txt"), "z").unwrap();
    assert_eq!(
        only_here(&shop).as_deref(),
        Some("1 commit that is not pushed and 1 changed file")
    );

    let unknown = only_here(dir.path());
    assert_eq!(unknown.as_deref(), Some("work that git could not list"));

    let to = dir.path().join("elsewhere/shop");
    let half = dir.path().join("elsewhere/.shop.cdeck-clone");
    std::fs::create_dir_all(&half).unwrap();
    let missing = clone(&origin(&url, Some("wip")), &to, &env).unwrap_err();
    assert!(missing.hint.unwrap().starts_with("Push the branch"));
    assert!(!to.exists() && !half.exists(), "nothing is left of it");
    clone(&origin(&url, Some("main")), &to, &env).unwrap();
    assert!(to.join("web/a.txt").is_file() && !half.exists());
    std::fs::write(to.join("mine.txt"), "").unwrap();
    clone(&origin(&url, None), &to, &env).unwrap();
    assert!(to.join("mine.txt").is_file(), "what is there stays");
}
