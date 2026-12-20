//! Creating a profile (directory, seed, shares, registry entry), deleting one,
//! and bringing its directory up to date before a session starts in it.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::env::Env;
use crate::model::launch::invalidate_launch_table;
use crate::model::paths::{Home, PathError, validate_profile_name};
use crate::model::registry::{Kind, Profile, Provider, Registry};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::accounts::clock::Now;
use crate::accounts::fsx::{exists, mkdir_private};
use crate::accounts::seed::{build_seed, read_default_config, write_seed};
use crate::accounts::settings_sync::{Paths, sync_settings, write_inject_settings};
use crate::accounts::share::{Applied, apply_links, detached_shares, links_current, plan_links};

/// What a new profile is asked to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProfile {
    pub name: String,
    pub provider: Provider,
    pub share: (bool, bool),
    /// Copy the default setup's MCP servers, secrets included (asked for explicitly).
    pub mcp: bool,
    /// Copy the projects the default setup already trusts.
    pub trust: bool,
}

/// Why a profile could not be created.
#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error(transparent)]
    Path(#[from] PathError),
    #[error("{0}")]
    Full(String),
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Put(#[from] crate::model::registry::PutError),
}

/// Write the registry and drop the launch table built from it, as every registry change does.
pub fn save_registry(home: &Home, registry: &Registry) -> io::Result<()> {
    registry.write(&home.registry())?;
    invalidate_launch_table(home)
}

/// A config directory for a new profile that no existing profile is using. A
/// renamed profile keeps the directory it was created with, so a new profile
/// taking the old name gets a suffix rather than another profile's login.
pub fn free_config_dir(
    name: &str,
    registry: &Registry,
    home: &Home,
) -> Result<PathBuf, CreateError> {
    let used: BTreeSet<PathBuf> = registry
        .profiles
        .iter()
        .filter_map(Profile::dir)
        .filter_map(|dir| Path::new(dir).parent().map(Path::to_path_buf))
        .collect();
    for attempt in 1..100 {
        let candidate = if attempt == 1 {
            name.to_owned()
        } else {
            format!("{name}-{attempt}")
        };
        let root = home.profile_root(&candidate)?;
        if !exists(&root) && !used.contains(&root) {
            return Ok(home.profile_config_dir(&candidate)?);
        }
    }
    let parent = home
        .profile_root(name)
        .ok()
        .and_then(|root| root.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| home.root().join("profiles"));
    Err(CreateError::Full(format!(
        "No free directory for \"{name}\" under {}.",
        parent.display()
    )))
}

/// Create a profile: directory, seed, shares, registry entry. Returns the record
/// and what was shared.
pub fn create_profile(
    home: &Home,
    env: &Env,
    registry: &mut Registry,
    asked: &NewProfile,
    now: Now,
) -> Result<(Profile, Applied), CreateError> {
    let taken = registry.names();
    let validated = validate_profile_name(
        &asked.name,
        taken.iter().map(String::as_str),
        crate::model::paths::folds_case(),
    )?;
    let config_dir = free_config_dir(&validated, registry, home)?;
    let config_dir = config_dir.to_string_lossy().into_owned();
    mkdir_private(Path::new(&config_dir))?;

    let default_dir = crate::accounts::paths::default_config_dir(home, env);
    let source = read_default_config(&default_dir);
    write_seed(&config_dir, &build_seed(&source, asked.mcp, asked.trust))?;
    let linked = apply_links(&plan_links(&default_dir, &config_dir, asked.share)?, now.ms)?;

    let entry = serde_json::json!({
        "name": validated,
        "provider": match asked.provider {
            Provider::Anthropic => "anthropic",
            Provider::Zai => "zai",
        },
        "share": { "config": asked.share.0, "history": asked.share.1 },
        "dir": config_dir,
    });
    let record = registry.put(&entry, &now.iso(), &crate::accounts::support::cwd(), None)?;
    save_registry(home, registry)?;
    tracing::info!(target: "profile", "profile created; name = {}, provider = {:?}, share = {:?}", record.name, asked.provider, asked.share);
    Ok((record, linked))
}

/// What deleting a profile took away.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Deleted {
    /// The profile's directory, when it had one (a local server has none).
    pub root: Option<PathBuf>,
    pub removed: bool,
    /// Renewal jobs unscheduled: only when no Anthropic profile remains (the service area owns the schedule).
    pub unscheduled: Vec<String>,
}

/// Delete a profile's directory and registry entry. The shares inside it are
/// symlinks, so removing the directory never reaches what they point at.
pub fn delete_profile(
    home: &Home,
    registry: &mut Registry,
    profile: &Profile,
) -> io::Result<Deleted> {
    let root = profile
        .dir()
        .map(crate::accounts::paths::canon)
        .and_then(|dir| Path::new(&dir).parent().map(Path::to_path_buf));
    if let Some(root) = &root {
        match std::fs::remove_dir_all(root) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    let removed = registry.remove(&profile.name);
    save_registry(home, registry)?;
    let renew = crate::accounts::store::read_renew_state(home);
    let _ = crate::accounts::store::write_renew_state(
        home,
        &crate::accounts::store::without_profile(&Value::Object(renew), &profile.name),
    );
    tracing::info!(target: "profile", "profile deleted; name = {}", profile.name);
    Ok(Deleted {
        root,
        removed,
        unscheduled: Vec::new(),
    })
}

/// What a launch (or a pinned shell) needs to know about the directory it starts in.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prepared {
    pub config_dir: String,
    pub claude_args: Vec<String>,
    pub occupied: Vec<String>,
    pub adopted: Vec<String>,
    pub kept: Vec<String>,
    pub detached: Vec<String>,
    pub folded: Vec<String>,
    pub settings_error: Option<String>,
    pub recreated: bool,
}

/// Bring a profile's directory up to date: links restored, settings synced, the
/// injectable settings written. `inject` are env entries that must reach Claude
/// Code in a tier that outranks every settings file (the router's endpoint).
pub fn prepare_launch(
    home: &Home,
    env: &Env,
    profile: &Profile,
    inject: Option<&Map<String, Value>>,
    now: Now,
) -> io::Result<Prepared> {
    let config_dir = profile.dir().map_or_else(
        || home.root().to_string_lossy().into_owned(),
        crate::accounts::paths::canon,
    );
    // A directory that vanished is worth saying out loud: Claude Code keys its
    // credentials by this path, so an empty directory here picks up whatever
    // login the old one had.
    let recreated = !exists(Path::new(&config_dir));
    mkdir_private(Path::new(&config_dir))?;
    let default_dir = crate::accounts::paths::default_config_dir(home, env);
    let share = profile.share().unwrap_or((true, true));
    let mut result = Prepared {
        config_dir: config_dir.clone(),
        claude_args: Vec::new(),
        occupied: Vec::new(),
        adopted: Vec::new(),
        kept: Vec::new(),
        detached: Vec::new(),
        folded: Vec::new(),
        settings_error: None,
        recreated,
    };
    let root = Path::new(&config_dir)
        .parent()
        .map_or_else(|| PathBuf::from(&config_dir), Path::to_path_buf);
    // The fast path: every shared item is already a link, so nothing is planned.
    if (share.0 || share.1) && !links_current(&default_dir, &config_dir, share) {
        let linked = apply_links(&plan_links(&default_dir, &config_dir, share)?, now.ms)?;
        result.occupied = linked.occupied;
        result.adopted = linked.adopted;
        result.kept = linked.kept;
    }
    if share.0 {
        let zai = profile.provider() == Some(Provider::Zai);
        let paths = Paths::new(&default_dir, &root.to_string_lossy(), &config_dir);
        let synced = sync_settings(&paths, zai, &home.credentials_lock())?;
        result.folded = synced.folded;
        result.settings_error = synced.error;
    }
    if let Some(injected) = write_inject_settings(&root.to_string_lossy(), inject, now.ms)? {
        result.claude_args.push("--settings".into());
        result
            .claude_args
            .push(injected.to_string_lossy().into_owned());
    }
    result.detached = detached_shares(&config_dir, share);
    tracing::debug!(target: "profile", "launch prepared; name = {}, configDir = {config_dir}", profile.name);
    Ok(result)
}

/// The fields a listing shows for a local server.
#[must_use]
pub fn local_fields(profile: &Profile) -> Option<Value> {
    let Kind::Local {
        url,
        network,
        model,
        equivalent,
    } = &profile.kind
    else {
        return None;
    };
    Some(serde_json::json!({
        "primary": false,
        "url": url,
        "network": network,
        "local": network != "internet",
        "model": {
            "id": model.id,
            "contextWindow": model.context_window,
            "tools": model.tools,
        },
        "equivalent": equivalent,
    }))
}
