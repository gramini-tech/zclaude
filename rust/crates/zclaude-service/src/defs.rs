//! The long-running services zclaude asks the operating system to keep:
//! labels, units, commands and log names as Node's router/daemon.js,
//! sync/service.js and sync/keys-agent.js define them.

/// One service: its launchd label, systemd unit, what it runs and where it logs.
#[derive(Debug, PartialEq, Eq)]
pub struct Def {
    /// The short name `setup services` and the API use.
    pub name: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub description: &'static str,
    /// What the zclaude binary is run with.
    pub args: &'static [&'static str],
    pub log_name: &'static str,
    /// `refresh` restarts a running one whose file is current: nothing in flight to cut.
    pub restart_on_update: bool,
}

/// The daemon: routes, serves the console and the API. A clean exit (never, in Rust, while zclaude is on) stays down.
pub const ROUTER: Def = Def {
    name: "router",
    label: "com.zclaude.router",
    unit: "zclaude-router.service",
    description: "zclaude router: one router for every Claude Code session on this machine",
    args: &["router", "serve"],
    log_name: "router.log",
    restart_on_update: false,
};

pub const SYNC: Def = Def {
    name: "sync",
    label: "com.zclaude.sync",
    unit: "zclaude-sync.service",
    description: "zclaude sync: keeps this machine's profiles in step with your other machines",
    args: &["sync", "watch"],
    log_name: "sync.log",
    restart_on_update: false,
};

/// Started on demand, exits when idle.
pub const KEYS: Def = Def {
    name: "keys",
    label: "com.zclaude.keys",
    unit: "zclaude-keys.service",
    description: "zclaude keys: sync's Keychain secrets for commands in an SSH session",
    args: &["sync", "keys"],
    log_name: "keys.log",
    restart_on_update: true,
};

/// Every service, in the order `setup services` lists them.
pub const SERVICES: [&Def; 3] = [&ROUTER, &SYNC, &KEYS];

/// The renewal schedule's launchd label and systemd timer (a timer and its same-named service).
pub const RENEW_LABEL: &str = "com.zclaude.renew";
pub const RENEW_TIMER: &str = "zclaude-renew.timer";
pub const RENEW_SERVICE: &str = "zclaude-renew.service";
/// What the schedule runs.
pub const RENEW_ARGS: [&str; 2] = ["self", "renew"];
/// Six hours: tokens last hours, and each refresh spends a rotation.
pub const RENEW_INTERVAL_SECS: u64 = 6 * 60 * 60;

/// The service a name or a sync/keys alias picks.
#[must_use]
pub fn find(name: &str) -> Option<&'static Def> {
    SERVICES.iter().copied().find(|d| d.name == name)
}
