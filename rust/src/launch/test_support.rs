//! A scratch machine for the launch tests: a home, a default `~/.claude`, and a
//! fake `claude` first on PATH that records its argv and environment.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use crate::model::env::Env;
use crate::model::paths::Home;

use crate::launch::envs::{Vars, env_of};

pub struct World {
    pub dir: tempfile::TempDir,
    pub home: Home,
    pub vars: Vars,
    pub env: Env,
    pub out: PathBuf,
    pub claude: PathBuf,
}

/// A scratch machine: a home, a default `~/.claude`, and a fake claude first on PATH.
pub fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join(".zclaude"));
    std::fs::create_dir_all(dir.path().join(".claude")).unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    std::fs::write(&claude, "#!/bin/sh\n{ printf 'ARGV'; for a in \"$@\"; do printf '|%s' \"$a\"; done; echo; env | sort; } > \"$FAKE_OUT\"\nexit ${FAKE_EXIT:-0}\n").unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = dir.path().join("seen.txt");
    let vars: Vars = [
        ("PATH", format!("{}:/usr/bin:/bin", bin.display())),
        ("HOME", dir.path().display().to_string()),
        ("FAKE_OUT", out.display().to_string()),
        ("ANTHROPIC_PROFILE", "hijack".to_owned()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    let env = env_of(&vars);
    World {
        dir,
        home,
        vars,
        env,
        out,
        claude,
    }
}

pub fn login(world: &World, name: &str, provider: &str) -> String {
    let dir = world.home.root().join("profiles").join(name).join("home");
    format!(
        "\"{name}\":{{\"name\":\"{name}\",\"provider\":\"{provider}\",\"login\":{{\"dir\":\"{}\",\"share\":{{\"config\":false,\"history\":false}},\"account\":null}}}}",
        dir.display()
    )
}

pub fn registry(world: &World, entries: &[String]) {
    std::fs::create_dir_all(world.home.root()).unwrap();
    std::fs::write(
        world.home.registry(),
        format!("{{\"version\":2,\"profiles\":{{{}}}}}", entries.join(",")),
    )
    .unwrap();
}

pub struct Seen {
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
}

pub fn seen(world: &World) -> Seen {
    let text = std::fs::read_to_string(&world.out).unwrap();
    let mut lines = text.lines();
    let argv = lines
        .next()
        .unwrap()
        .split('|')
        .skip(1)
        .map(str::to_owned)
        .collect();
    let env = lines
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    Seen { argv, env }
}
