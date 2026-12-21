//! The accounts lane's goldens: every file the Rust writers produce, compared
//! byte for byte with what Node's own writers left for the same calls, on the
//! same tree and the same clock. `rust/goldens/accounts-writers.mjs` records the
//! calls (each with what it changed); this replays them here, step by step.

use std::path::{Path, PathBuf};

use crate::model::credentials::SystemSecurity;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::providers::ProviderId;
use serde_json::{Map, Value};

use crate::accounts::clock::Now;
use crate::accounts::create::NewProfile;
use crate::accounts::settings_sync::Paths;
use crate::model::keychain::SystemKeychain;

/// Written by Node's own writers, by rust/goldens/accounts-writers.mjs.
const BUNDLE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/accounts/bundle.json"
));

fn root_of(bundle: &Value) -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("/nonexistent"));
    let recorded = PathBuf::from(bundle.get("root").unwrap().as_str().unwrap());
    assert_eq!(
        recorded
            .strip_prefix(&here)
            .ok()
            .map(|p| p.to_string_lossy().into_owned()),
        Some("tmp/rust-spike/accounts-goldens/root".to_owned()),
        "the bundle was written on another machine: run node rust/goldens/accounts-writers.mjs"
    );
    recorded
}

fn env_for(root: &Path) -> Env {
    let home = root.join("home").to_string_lossy().into_owned();
    let zclaude = root.join("zclaude").to_string_lossy().into_owned();
    Env::from_pairs([
        ("HOME", home.as_str()),
        ("ZCLAUDE_HOME", zclaude.as_str()),
        ("ZCLAUDE_NO_KEYCHAIN", "1"),
    ])
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn write(root: &Path, rel: &str, contents: &str) -> Result<(), String> {
    let path = root.join(rel);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, contents).map_err(|e| e.to_string())
}

fn profile_of(registry: &Registry, name: &str) -> Result<Profile, String> {
    registry
        .get(name)
        .cloned()
        .ok_or_else(|| format!("{name} is not registered"))
}

/// One writer call, as Node made it.
#[allow(clippy::too_many_lines)]
fn replay(step: &Value, root: &Path, env: &Env, now: Now) -> Result<(), String> {
    let home = Home::at(root.join("zclaude"));
    let mut registry = crate::accounts::support::registry(&home);
    let security = SystemSecurity;
    let kc = SystemKeychain;
    let cwd = Path::new("/");
    let default_dir = root.join("home/.claude").to_string_lossy().into_owned();
    let op = text(step, "op");
    match op {
        "writeFile" => write(root, text(step, "path"), text(step, "text")),
        "detach" => {
            let profile = profile_of(&registry, text(step, "profile"))?;
            let link = Path::new(profile.dir().unwrap_or_default()).join(text(step, "item"));
            std::fs::remove_file(&link).map_err(|e| e.to_string())?;
            std::fs::create_dir(&link).map_err(|e| e.to_string())
        }
        "createProfile" => {
            let args = step.get("args").ok_or("createProfile needs args")?;
            let (config, history) = share_of(args.get("share"))?;
            let asked = NewProfile {
                name: text(args, "name").to_owned(),
                provider: ProviderId::parse(text(args, "provider"))
                    .unwrap_or(ProviderId::Anthropic),
                share: (config, history),
                mcp: args.get("mcp") == Some(&Value::Bool(true)),
                trust: args.get("trust") == Some(&Value::Bool(true)),
            };
            crate::accounts::create::create_profile(&home, env, &mut registry, &asked, now)
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        "putRegistered" => {
            // Node's argument is what a client sends `POST profiles`: the flat add shape `put`
            // reads, with a server spelled `vllm`, which version 2 spells `local` (and refuses
            // as `vllm` from a client).
            let mut entry = step
                .get("entry")
                .ok_or("putRegistered needs an entry")?
                .clone();
            if entry.get("provider").and_then(Value::as_str) == Some("vllm") {
                entry["provider"] = Value::from("local");
                // Node's class word is a tier in version 2 (haiku: T4), as the converter reads it.
                if let Some(tier) = entry
                    .get("equivalent")
                    .and_then(Value::as_str)
                    .and_then(crate::model::tiers::Tier::of_claude_family)
                {
                    entry["standIn"] = Value::from(tier.as_str());
                }
            }
            registry
                .put(&entry, &now.iso(), cwd, None)
                .map_err(|e| e.to_string())?;
            crate::accounts::create::save_registry(&home, &registry).map_err(|e| e.to_string())
        }
        "patchRegistered" => {
            let patch = step.get("patch").ok_or("patchRegistered needs a patch")?;
            registry
                .patch(text(step, "name"), patch)
                .map_err(|e| e.to_string())?;
            crate::accounts::create::save_registry(&home, &registry).map_err(|e| e.to_string())
        }
        "renameRegistered" => {
            registry.rename(text(step, "from"), text(step, "to"));
            crate::accounts::create::save_registry(&home, &registry).map_err(|e| e.to_string())
        }
        "removeRegistered" => {
            registry.remove(text(step, "name"));
            crate::accounts::create::save_registry(&home, &registry).map_err(|e| e.to_string())
        }
        "saveCredential" => {
            let credential = step
                .get("credential")
                .ok_or("saveCredential needs a credential")?;
            let given = crate::accounts::store::GivenKey {
                api_key: text(credential, "apiKey").to_owned(),
                email: text(credential, "email").to_owned(),
                user_id: text(credential, "userId").to_owned(),
                key_name: text(credential, "keyName").to_owned(),
                source: text(credential, "source").to_owned(),
            };
            crate::accounts::store::save_key(
                &home,
                &registry,
                text(step, "profile"),
                &given,
                env,
                &kc,
                now,
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        }
        "deleteCredential" => {
            crate::accounts::store::delete_key(&home, &registry, text(step, "profile"), env, &kc);
            Ok(())
        }
        "writeIdentityBlock" => {
            crate::accounts::identity::write_identity_block(text(step, "dir"), step.get("account"))
                .map_err(|e| e.to_string())
        }
        "keepShadow" => {
            let profile = profile_of(&registry, text(step, "profile"))?;
            crate::accounts::shadow::keep(&home, &profile, env, &security, &kc)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        "forgetShadow" => {
            let profile = profile_of(&registry, text(step, "profile"))?;
            crate::accounts::shadow::forget(&home, profile.dir().unwrap_or_default(), env, &kc);
            Ok(())
        }
        "syncSettings" => {
            let profile = profile_of(&registry, text(step, "profile"))?;
            let dir = profile.dir().unwrap_or_default().to_owned();
            let profile_root = Path::new(&dir)
                .parent()
                .ok_or("a config directory without a parent")?
                .to_string_lossy()
                .into_owned();
            let paths = Paths::new(&default_dir, &profile_root, &dir);
            crate::accounts::settings_sync::sync_settings(
                &paths,
                text(step, "provider") == "zai",
                &root.join("credentials.lock"),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        }
        "writeInjectSettings" => {
            let inject: Map<String, Value> = step
                .get("inject")
                .and_then(Value::as_object)
                .cloned()
                .ok_or("writeInjectSettings needs inject")?;
            crate::accounts::settings_sync::write_inject_settings(
                &root.join(text(step, "profileRoot")).to_string_lossy(),
                Some(&inject),
                now.ms,
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        }
        "writeState" => {
            crate::accounts::store::patch_state(&home, step.get("patch").unwrap_or(&Value::Null))
                .map_err(|e| e.to_string())
        }
        "writeRenewState" => crate::model::renew_state::RenewState::from_value(
            step.get("state").unwrap_or(&Value::Null),
        )
        .write(&home)
        .map_err(|e| e.to_string()),
        "forgetRenew" => crate::model::renew_state::RenewState::read(&home)
            .without_profile(text(step, "name"))
            .write(&home)
            .map_err(|e| e.to_string()),
        "linkShares" => {
            let profile = profile_of(&registry, text(step, "profile"))?;
            let share = share_of(step.get("share"))?;
            let dir = profile.dir().unwrap_or_default().to_owned();
            let plan = crate::accounts::share::plan_links(&default_dir, &dir, share)
                .map_err(|e| e.to_string())?;
            crate::accounts::share::apply_links(&plan, now.ms)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        other => Err(format!("no Rust writer replays `{other}`")),
    }
}

fn share_of(share: Option<&Value>) -> Result<(bool, bool), String> {
    let share = share.ok_or("a share is needed")?;
    Ok((
        share.get("config") != Some(&Value::Bool(false)),
        share.get("history") != Some(&Value::Bool(false)),
    ))
}

/// Whether a file is as Node left it. Node wrote the registry in version 1: that file is
/// compared as the records the registry's converter reads in Node's bytes, not as bytes.
fn same_as_node(rel: &str, found: &str, expected: &str) -> bool {
    if rel != "zclaude/profiles.json" {
        return found == expected;
    }
    let parse = |text: &str| serde_json::from_str::<Value>(text).ok();
    match (parse(found), parse(expected)) {
        (Some(found), Some(node)) => {
            found == crate::model::registry::v1::convert(&node, Path::new("/")).0
        }
        _ => false,
    }
}

/// The tree as Rust left it against what the step says Node left: every changed
/// file byte for byte, every removed one gone, every link pointing where Node's did.
fn compare(step: &Value, root: &Path, index: usize) -> Vec<String> {
    let tree = step.get("tree").unwrap_or(&Value::Null);
    let mut wrong = Vec::new();
    for (rel, expected) in tree
        .get("files")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        match std::fs::read_to_string(root.join(rel)) {
            Ok(found) if same_as_node(rel, &found, expected.as_str().unwrap_or_default()) => {}
            Ok(found) => wrong.push(format!(
                "step {index} ({}): {rel} differs\n  rust: {}\n  node: {}",
                text(step, "op"),
                first_gap(&found, expected.as_str().unwrap_or_default()),
                expected
            )),
            Err(_) => wrong.push(format!(
                "step {index} ({}): {rel} is missing",
                text(step, "op")
            )),
        }
    }
    for rel in list(tree.get("removed")) {
        if listed(root, rel) {
            wrong.push(format!(
                "step {index} ({}): {rel} should be gone",
                text(step, "op")
            ));
        }
    }
    for (rel, expected) in tree
        .get("links")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let found = std::fs::read_link(root.join(rel)).ok();
        if found.as_ref().and_then(|p| p.to_str()) != expected.as_str() {
            wrong.push(format!(
                "step {index} ({}): link {rel} points at {found:?}, Node's at {expected}",
                text(step, "op")
            ));
        }
    }
    for rel in list(tree.get("linksRemoved")) {
        if std::fs::symlink_metadata(root.join(rel)).is_ok_and(|m| m.file_type().is_symlink()) {
            wrong.push(format!(
                "step {index} ({}): link {rel} should be gone",
                text(step, "op")
            ));
        }
    }
    wrong
}

/// The first place two texts part, with some context from the Rust one.
fn first_gap(found: &str, expected: &str) -> String {
    let at = found
        .chars()
        .zip(expected.chars())
        .position(|(a, b)| a != b)
        .unwrap_or(found.chars().count().min(expected.chars().count()));
    let skip = at.saturating_sub(60);
    let snippet: String = found.chars().skip(skip).take(200).collect();
    format!("(at char {at}, of {}) ...{snippet}", found.chars().count())
}

/// Whether Node's walk would list this path: it does not descend a link.
fn listed(root: &Path, rel: &str) -> bool {
    let mut at = root.to_path_buf();
    for part in rel.split('/') {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.file_type().is_symlink() => return false,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    true
}

fn list(value: Option<&Value>) -> Vec<&str> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

#[test]
fn every_file_the_accounts_writers_write_is_what_node_wrote() {
    let bundle: Value = serde_json::from_str(BUNDLE).unwrap();
    let root = root_of(&bundle);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let env = env_for(&root);
    let now = Now {
        ms: bundle.get("fixedNow").unwrap().as_i64().unwrap(),
    };
    let steps = bundle.get("steps").unwrap().as_array().unwrap();
    let mut wrong = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        if let Err(error) = replay(step, &root, &env, now) {
            wrong.push(format!("step {index} ({}): {error}", text(step, "op")));
            break;
        }
        wrong.extend(compare(step, &root, index));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
