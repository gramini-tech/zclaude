//! The update path end to end against a fake release server on a loopback port,
//! and against a fake `gh`. Nothing here touches the real `~/.cdeck` or the network.

use std::path::{Path, PathBuf};

use crate::model::testkit::{Answer, Requests, http_server};

use crate::model::env::Env;
use crate::model::paths::{Home, hex};
use sha2::{Digest, Sha256};

use crate::admin::release::{REPO, ReleaseError, SUMS_ASSET, Source, this_asset};
use crate::admin::update::latest_version;
#[cfg(unix)]
use crate::admin::update::{Outcome, UpdateError, update_binary};

/// A fake GitHub: `/repos/<repo>/releases/latest` and the files it names (`model::testkit`'s server).
struct FakeServer {
    base: String,
    hits: Requests,
}

/// Serve `tag` (or a 404 for the latest release when `None`) with the given files.
fn serve(tag: Option<&str>, files: Vec<(String, Vec<u8>)>) -> FakeServer {
    let tag = tag.map(str::to_owned);
    let (base, hits) = http_server(move |seen| {
        let path = seen.path();
        let base = format!("http://{}", seen.header("host").unwrap_or_default());
        if path == format!("/repos/{REPO}/releases/latest") {
            return match &tag {
                Some(tag) => {
                    let assets: Vec<serde_json::Value> = files
                        .iter()
                        .map(|(name, _)| {
                            serde_json::json!({
                                "name": name,
                                "url": format!("{base}/assets/{name}"),
                                "browser_download_url": format!("{base}/download/{name}"),
                            })
                        })
                        .collect();
                    Answer::ok(&serde_json::json!({ "tag_name": tag, "assets": assets }))
                }
                None => Answer::status(404, "{}"),
            };
        }
        let name = path
            .strip_prefix("/download/")
            .or_else(|| path.strip_prefix("/assets/"));
        match name.and_then(|name| files.iter().find(|(n, _)| n == name)) {
            Some((_, bytes)) => Answer::bytes(200, bytes.clone())
                .with_header("content-type", "application/octet-stream"),
            None => Answer::status(404, ""),
        }
    });
    FakeServer { base, hits }
}

fn sum_of(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// A release whose binary for this platform is `script`, with honest sums.
fn honest_release(tag: &str, script: &str) -> FakeServer {
    let asset = this_asset().unwrap();
    let sums = format!("{}  {asset}\n", sum_of(script.as_bytes()));
    serve(
        Some(tag),
        vec![
            (asset, script.as_bytes().to_vec()),
            (SUMS_ASSET.to_owned(), sums.into_bytes()),
        ],
    )
}

fn http(server: &FakeServer) -> Source {
    Source::Http {
        base: server.base.clone(),
        token: None,
    }
}

const GOOD: &str = "#!/bin/sh\necho 'cdeck 9.9.9'\n";

fn scratch_target(dir: &Path) -> PathBuf {
    let target = dir.join("bin/cdeck");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, "old binary").unwrap();
    target
}

fn staged_leftovers(target: &Path) -> usize {
    std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count()
}

fn hits_on(server: &FakeServer, needle: &str) -> usize {
    server
        .hits
        .lock()
        .unwrap()
        .iter()
        .filter(|seen| seen.path().contains(needle))
        .count()
}

#[cfg(unix)]
#[test]
fn an_update_downloads_verifies_runs_and_replaces_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let server = honest_release("v9.9.9", GOOD);
    let asset = this_asset().unwrap();
    let report = update_binary(&http(&server), &asset, &target, "0.1.0", false).unwrap();
    assert_eq!(report.outcome, Outcome::Updated);
    assert_eq!(
        (report.from.as_str(), report.to.as_str()),
        ("0.1.0", "9.9.9")
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), GOOD);
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    assert_eq!(staged_leftovers(&target), 0);
}

#[cfg(unix)]
#[test]
fn a_checksum_mismatch_is_refused_and_the_binary_stays() {
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let asset = this_asset().unwrap();
    let sums = format!("{}  {asset}\n", sum_of(b"something else"));
    let server = serve(
        Some("v9.9.9"),
        vec![
            (asset.clone(), GOOD.as_bytes().to_vec()),
            (SUMS_ASSET.to_owned(), sums.into_bytes()),
        ],
    );
    let error = update_binary(&http(&server), &asset, &target, "0.1.0", false).unwrap_err();
    assert!(
        matches!(
            error,
            UpdateError::Release(ReleaseError::ChecksumMismatch { .. })
        ),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "old binary");
    assert_eq!(
        staged_leftovers(&target),
        0,
        "the refused download is deleted"
    );
}

#[cfg(unix)]
#[test]
fn an_asset_the_sums_do_not_list_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let asset = this_asset().unwrap();
    let sums = format!("{}  cdeck-some-other-target\n", sum_of(GOOD.as_bytes()));
    let server = serve(
        Some("v9.9.9"),
        vec![
            (asset.clone(), GOOD.as_bytes().to_vec()),
            (SUMS_ASSET.to_owned(), sums.into_bytes()),
        ],
    );
    let error = update_binary(&http(&server), &asset, &target, "0.1.0", false).unwrap_err();
    assert!(
        matches!(error, UpdateError::Release(ReleaseError::NoSum { .. })),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "old binary");
}

#[cfg(unix)]
#[test]
fn a_release_missing_the_binary_or_the_sums_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let asset = this_asset().unwrap();
    let only_sums = serve(Some("v9.9.9"), vec![(SUMS_ASSET.to_owned(), Vec::new())]);
    assert!(matches!(
        update_binary(&http(&only_sums), &asset, &target, "0.1.0", false).unwrap_err(),
        UpdateError::Release(ReleaseError::NoSum { .. })
    ));
    let no_sums = serve(
        Some("v9.9.9"),
        vec![(asset.clone(), GOOD.as_bytes().to_vec())],
    );
    assert!(matches!(
        update_binary(&http(&no_sums), &asset, &target, "0.1.0", false).unwrap_err(),
        UpdateError::Release(ReleaseError::NoAsset { .. })
    ));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "old binary");
}

#[cfg(unix)]
#[test]
fn a_download_that_does_not_run_is_not_installed() {
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let server = honest_release("v9.9.9", "#!/bin/sh\necho 'not us'\n");
    let asset = this_asset().unwrap();
    let error = update_binary(&http(&server), &asset, &target, "0.1.0", false).unwrap_err();
    assert!(matches!(error, UpdateError::NotRunnable(_)), "{error}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "old binary");
    assert_eq!(staged_leftovers(&target), 0);
}

#[cfg(unix)]
#[test]
fn the_newest_version_downloads_nothing_unless_forced() {
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let server = honest_release("v0.1.0", GOOD);
    let asset = this_asset().unwrap();
    let report = update_binary(&http(&server), &asset, &target, "0.1.0", false).unwrap();
    assert_eq!(report.outcome, Outcome::UpToDate);
    assert_eq!(hits_on(&server, "/download/"), 0);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "old binary");
    let forced = update_binary(&http(&server), &asset, &target, "0.1.0", true).unwrap();
    assert_eq!(forced.outcome, Outcome::Updated);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), GOOD);
}

#[test]
fn no_release_published_is_its_own_error() {
    let server = serve(None, Vec::new());
    assert!(matches!(
        http(&server).latest().unwrap_err(),
        ReleaseError::NoRelease
    ));
}

#[test]
fn an_unreachable_server_is_a_network_error_not_a_panic() {
    let source = Source::Http {
        base: "http://127.0.0.1:1".into(),
        token: None,
    };
    assert!(matches!(
        source.latest().unwrap_err(),
        ReleaseError::Network(_)
    ));
}

#[test]
fn the_latest_lookup_is_remembered_for_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("z"));
    let server = honest_release("v3.2.1", GOOD);
    let env = Env::from_pairs([
        ("CDECK_RELEASES_URL", server.base.as_str()),
        ("PATH", "/nonexistent"),
    ]);
    assert_eq!(latest_version(&home, &env, false).as_deref(), Some("3.2.1"));
    assert_eq!(latest_version(&home, &env, false).as_deref(), Some("3.2.1"));
    assert_eq!(
        hits_on(&server, "releases/latest"),
        1,
        "the second answer came from update-check.json"
    );
    assert_eq!(latest_version(&home, &env, true).as_deref(), Some("3.2.1"));
    assert_eq!(
        hits_on(&server, "releases/latest"),
        2,
        "a forced check asks again"
    );
    let quiet = Env::from_pairs([("CDECK_NO_UPDATE_CHECK", "1"), ("PATH", "/nonexistent")]);
    let fresh = Home::at(dir.path().join("other"));
    assert_eq!(
        latest_version(&fresh, &quiet, false),
        None,
        "the opt-out never asks"
    );
}

#[test]
fn a_lookup_that_finds_no_release_is_remembered_too() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("z"));
    let none = serve(None, Vec::new());
    let env = Env::from_pairs([
        ("CDECK_RELEASES_URL", none.base.as_str()),
        ("PATH", "/nonexistent"),
    ]);
    assert_eq!(latest_version(&home, &env, false), None);
    assert_eq!(latest_version(&home, &env, false), None);
    assert_eq!(
        hits_on(&none, "releases/latest"),
        1,
        "no release yet: one lookup an hour, not one per call"
    );
    // A version found before survives a failed lookup, and the failure is retried within the hour.
    let found = honest_release("v3.2.1", GOOD);
    let up = Env::from_pairs([
        ("CDECK_RELEASES_URL", found.base.as_str()),
        ("PATH", "/nonexistent"),
    ]);
    assert_eq!(latest_version(&home, &up, true).as_deref(), Some("3.2.1"));
    assert_eq!(latest_version(&home, &env, true).as_deref(), Some("3.2.1"));
    let last = crate::admin::update::cached_latest(&home).unwrap();
    assert!(!last.found && last.latest.as_deref() == Some("3.2.1"));
}

#[cfg(unix)]
#[test]
fn a_signed_in_gh_serves_a_private_repository() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let asset = this_asset().unwrap();
    let files = dir.path().join("files");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join(&asset), GOOD).unwrap();
    std::fs::write(
        files.join(SUMS_ASSET),
        format!("{}  {asset}\n", sum_of(GOOD.as_bytes())),
    )
    .unwrap();
    let json = serde_json::json!({
        "tag_name": "v9.9.9",
        "assets": [{"name": asset}, {"name": SUMS_ASSET}],
    });
    let gh = dir.path().join("fakebin/gh");
    std::fs::create_dir_all(gh.parent().unwrap()).unwrap();
    std::fs::write(
        &gh,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n  auth) exit 0 ;;\n  api) printf '%s' '{json}' ;;\n  release) while [ $# -gt 0 ]; do case \"$1\" in -p) n=\"$2\" ;; -D) d=\"$2\" ;; esac; shift; done; cp \"{}/$n\" \"$d/$n\" ;;\nesac\n",
            files.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = Env::from_pairs([("PATH", gh.parent().unwrap().to_str().unwrap())]);
    let source = Source::pick(&env);
    assert!(matches!(source, Source::Gh(_)));
    let report = update_binary(&source, &asset, &target, "0.1.0", false).unwrap();
    assert_eq!(report.outcome, Outcome::Updated);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), GOOD);
    assert_eq!(staged_leftovers(&target), 0);
}

#[test]
fn replacing_a_binary_is_one_rename_that_leaves_no_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("cdeck");
    std::fs::write(&target, "old").unwrap();
    let new = dir.path().join("new.tmp");
    std::fs::write(&new, "new").unwrap();
    crate::admin::update::replace_binary(&new, &target).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
    assert!(!new.exists());
    assert!(crate::admin::update::replace_binary(&dir.path().join("absent"), &target).is_err());
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "new",
        "a failed replace leaves the old file"
    );
}

#[cfg(unix)]
#[test]
fn a_release_is_installed_over_a_release_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let server = honest_release("v0.7.0", GOOD);
    let asset = this_asset().unwrap();
    let report = update_binary(&http(&server), &asset, &target, "0.7.0-rc.1", false).unwrap();
    assert_eq!(
        report.outcome,
        Outcome::Updated,
        "0.7.0 is newer than 0.7.0-rc.1"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), GOOD);
}

#[test]
fn a_token_is_not_sent_to_a_mirror() {
    let server = honest_release("v3.2.1", GOOD);
    let env = Env::from_pairs([
        ("CDECK_RELEASES_URL", server.base.as_str()),
        ("GH_TOKEN", "ghp_secret"),
        ("PATH", "/nonexistent"),
    ]);
    assert_eq!(Source::pick(&env).latest().unwrap().version(), "3.2.1");
    let sent = server
        .hits
        .lock()
        .unwrap()
        .iter()
        .filter(|seen| seen.path().contains("releases/latest"))
        .flat_map(|seen| seen.headers.iter())
        .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
    assert!(!sent, "the mirror is asked without the GitHub token");
}

#[test]
#[cfg(unix)] // the fake release asset is a shell script, which Windows cannot run
fn a_token_does_not_follow_a_redirect_to_another_host() {
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let asset = this_asset().unwrap();
    // The asset host: serves the files by name and records what reaches it.
    let files = [
        (asset.clone(), GOOD.as_bytes().to_vec()),
        (
            SUMS_ASSET.to_owned(),
            format!("{}  {asset}\n", sum_of(GOOD.as_bytes())).into_bytes(),
        ),
    ];
    let (asset_host, asset_hits) = http_server(move |seen| {
        let name = seen.path().trim_start_matches('/');
        match files.iter().find(|(n, _)| n == name) {
            Some((_, bytes)) => Answer::bytes(200, bytes.clone())
                .with_header("content-type", "application/octet-stream"),
            None => Answer::status(404, ""),
        }
    });
    let asset_host_api = asset_host.clone();
    // The API host: a token makes the asset's API address the one used, and that redirects to the asset host.
    let asset_in_api = asset.clone();
    let (api, _) = http_server(move |seen| {
        let path = seen.path();
        let asset = &asset_in_api;
        let here = format!("http://{}", seen.header("host").unwrap_or_default());
        if path.ends_with("releases/latest") {
            return Answer::ok(&serde_json::json!({
                "tag_name": "v9.9.9",
                "assets": [
                    {"name": asset, "url": format!("{here}/assets/{asset}")},
                    {"name": SUMS_ASSET, "url": format!("{here}/assets/{SUMS_ASSET}")}
                ]
            }));
        }
        let name = path.rsplit('/').next().unwrap_or_default();
        Answer::status(302, "").with_header("location", &format!("{asset_host_api}/{name}"))
    });
    let source = Source::Http {
        base: api,
        token: Some("ghp_secret".into()),
    };
    update_binary(&source, &asset, &target, "0.1.0", false).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), GOOD);
    let authorised = asset_hits
        .lock()
        .unwrap()
        .iter()
        .flat_map(|seen| seen.headers.iter())
        .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
    assert!(!authorised, "the token stays on the API host");
}

/// A server that reads the request and never answers it.
fn silent_server() -> FakeServer {
    let (base, hits) = http_server(|_| {
        std::thread::sleep(std::time::Duration::from_secs(20));
        Answer::status(500, "")
    });
    FakeServer { base, hits }
}

#[test]
fn a_lookup_that_gets_no_answer_gives_up_in_seconds() {
    let server = silent_server();
    let started = std::time::Instant::now();
    let error = http(&server).latest().unwrap_err();
    assert!(matches!(error, ReleaseError::Network(_)), "{error}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(8),
        "the lookup waited {:?}; a stale cache must not hold a command or a page for ten seconds",
        started.elapsed()
    );
}

#[test]
fn a_check_dated_ahead_is_looked_up_again() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("z"));
    let server = honest_release("v3.2.1", GOOD);
    let env = Env::from_pairs([
        ("CDECK_RELEASES_URL", server.base.as_str()),
        ("PATH", "/nonexistent"),
    ]);
    let ahead = crate::model::time::now_ms().unsigned_abs() + 24 * 60 * 60 * 1000;
    std::fs::create_dir_all(home.root()).unwrap();
    crate::model::store::write_json_atomic(
        &home.root().join("update-check.json"),
        &serde_json::json!({ "latest": "1.0.0", "checkedAt": ahead, "found": true }),
        0o600,
    )
    .unwrap();
    assert_eq!(
        latest_version(&home, &env, false).as_deref(),
        Some("3.2.1"),
        "the clock went back: a check from the future is not fresh"
    );
}

#[cfg(unix)]
#[test]
fn a_binary_that_cannot_be_replaced_says_where_and_what_to_do() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let server = honest_release("v9.9.9", GOOD);
    let asset = this_asset().unwrap();
    let bin = target.parent().unwrap();
    let mode = std::fs::metadata(bin).unwrap().permissions();
    std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o555)).unwrap();
    let error = update_binary(&http(&server), &asset, &target, "0.1.0", false).unwrap_err();
    std::fs::set_permissions(bin, mode).unwrap();
    let message = error.to_string();
    assert!(message.contains(&target.display().to_string()), "{message}");
    let api = crate::model::api::ApiError::from(error);
    assert!(api.hint.is_some(), "the person is told a way on: {api}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "old binary");
    assert_eq!(
        staged_leftovers(&target),
        0,
        "the staged file went with the failure"
    );
}

#[cfg(unix)]
#[test]
fn staging_left_by_a_dead_update_is_removed_and_a_live_one_is_left() {
    let dir = tempfile::tempdir().unwrap();
    let target = scratch_target(dir.path());
    let bin = target.parent().unwrap();
    let dead = 999_999;
    assert!(!crate::model::router_state::pid_alive(dead));
    for name in [
        format!(".cdeck-update-{dead}.tmp"),
        format!(".cdeck-update-{dead}.sums.tmp"),
        ".cdeck-update-1.tmp".to_owned(),
        "cdeck.sums.tmp".to_owned(),
    ] {
        std::fs::write(bin.join(name), "left over").unwrap();
    }
    std::fs::create_dir_all(bin.join(format!(".gh-{dead}-{}/", this_asset().unwrap()))).unwrap();
    std::fs::create_dir_all(bin.join(format!(".gh-1-{}", this_asset().unwrap()))).unwrap();
    let server = honest_release("v9.9.9", GOOD);
    let asset = this_asset().unwrap();
    update_binary(&http(&server), &asset, &target, "0.1.0", false).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(bin)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| {
            n.starts_with('.')
                || std::path::Path::new(n)
                    .extension()
                    .is_some_and(|e| e == "tmp")
        })
        .collect();
    left.sort();
    let mut expected = vec![
        ".gh-1-".to_owned() + &asset,
        ".cdeck-update-1.tmp".to_owned(),
        "cdeck.sums.tmp".to_owned(),
    ];
    expected.sort();
    assert_eq!(
        left, expected,
        "the dead update's files went; a live pid's and what is not staging stayed"
    );
}
