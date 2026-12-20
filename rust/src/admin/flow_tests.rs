//! The update path end to end against a fake release server on a loopback port,
//! and against a fake `gh`. Nothing here touches the real `~/.zclaude` or the network.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::model::env::Env;
use crate::model::paths::{Home, hex};
use sha2::{Digest, Sha256};

use crate::admin::release::{REPO, ReleaseError, SUMS_ASSET, Source, this_asset};
use crate::admin::update::{Outcome, UpdateError, latest_version, update_binary};

/// A fake GitHub: `/repos/<repo>/releases/latest` and the files it names.
struct FakeServer {
    base: String,
    hits: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.base.trim_start_matches("http://"));
    }
}

fn answer(stream: &mut TcpStream, status: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

/// Serve `tag` (or a 404 for the latest release when `None`) with the given files.
fn serve(tag: Option<&str>, files: Vec<(String, Vec<u8>)>) -> FakeServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let release = tag.map(|tag| {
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
        serde_json::json!({ "tag_name": tag, "assets": assets }).to_string()
    });
    let (log, halt) = (Arc::clone(&hits), Arc::clone(&stop));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if halt.load(Ordering::Relaxed) {
                break;
            }
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0_u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(buf.get(..n).unwrap_or_default()).into_owned();
            let path = request
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            log.lock().unwrap().push(path.clone());
            if path == format!("/repos/{REPO}/releases/latest") {
                match &release {
                    Some(json) => answer(&mut stream, "200 OK", json.as_bytes()),
                    None => answer(&mut stream, "404 Not Found", b"{}"),
                }
            } else if let Some(name) = path
                .strip_prefix("/download/")
                .or_else(|| path.strip_prefix("/assets/"))
            {
                match files.iter().find(|(n, _)| n == name) {
                    Some((_, bytes)) => answer(&mut stream, "200 OK", bytes),
                    None => answer(&mut stream, "404 Not Found", b""),
                }
            } else {
                answer(&mut stream, "404 Not Found", b"");
            }
        }
    });
    FakeServer { base, hits, stop }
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

const GOOD: &str = "#!/bin/sh\necho 'zclaude 9.9.9'\n";

fn scratch_target(dir: &Path) -> PathBuf {
    let target = dir.join("bin/zclaude");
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
        .filter(|p| p.contains(needle))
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
    let sums = format!("{}  zclaude-some-other-target\n", sum_of(GOOD.as_bytes()));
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
        ("ZCLAUDE_RELEASES_URL", server.base.as_str()),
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
    let quiet = Env::from_pairs([("ZCLAUDE_NO_UPDATE_CHECK", "1"), ("PATH", "/nonexistent")]);
    let fresh = Home::at(dir.path().join("other"));
    assert_eq!(
        latest_version(&fresh, &quiet, false),
        None,
        "the opt-out never asks"
    );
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
    let target = dir.path().join("zclaude");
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
