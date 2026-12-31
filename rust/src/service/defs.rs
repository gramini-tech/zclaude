//! The long-running services cdeck asks the operating system to keep: labels, units, commands and
//! log names.

/// One service: its launchd label, systemd unit, what it runs and where it logs.
#[derive(Debug, PartialEq, Eq)]
pub struct Def {
    /// The short name `setup services` and the API use.
    pub name: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub description: &'static str,
    /// What the cdeck binary is run with.
    pub args: &'static [&'static str],
    pub log_name: &'static str,
}

/// The daemon: routes, serves the console and the API. A clean exit (never, in Rust, while cdeck is on) stays down.
pub const ROUTER: Def = Def {
    name: "router",
    label: "dev.cdeck.router",
    unit: "cdeck-router.service",
    description: "cdeck router: leads this machine's sessions and shares its accounts out among them",
    args: &["router", "serve"],
    log_name: "router.log",
};

/// Windows only: keeps the Linux distribution up in which the machine's sessions work.
pub const WSL: Def = Def {
    name: "wsl",
    label: "dev.cdeck.wsl",
    unit: "cdeck-wsl.service",
    description: "cdeck wsl: keeps the Linux distribution up that this machine's sessions work in",
    args: &["setup", "wsl", "hold"],
    log_name: "wsl.log",
};

/// Every service that this machine may have, in the order they are listed.
pub const EVERY: &[&Def] = if cfg!(windows) {
    &[&ROUTER, &WSL]
} else {
    &[&ROUTER]
};

/// Those of versions before 0.9, whose work the daemon does now.
pub const PAST: [&Def; 2] = [&SYNC, &KEYS];

pub const SYNC: Def = Def {
    name: "sync",
    label: "dev.cdeck.sync",
    unit: "cdeck-sync.service",
    description: "cdeck sync",
    args: &["sync", "watch"],
    log_name: "sync.log",
};

pub const KEYS: Def = Def {
    name: "keys",
    label: "dev.cdeck.keys",
    unit: "cdeck-keys.service",
    description: "cdeck keys",
    args: &["sync", "keys"],
    log_name: "keys.log",
};

/// A job that a scheduler ran, under each system's name for it.
#[derive(Debug, PartialEq, Eq)]
pub struct Schedule {
    pub label: &'static str,
    pub timer: &'static str,
    pub service: &'static str,
    /// The end of its crontab line.
    pub marker: &'static str,
}

/// The renewal of logins that earlier versions had scheduled.
pub const PAST_RENEWAL: Schedule = Schedule {
    label: "dev.cdeck.renew",
    timer: "cdeck-renew.timer",
    service: "cdeck-renew.service",
    marker: "# cdeck renew",
};

/// The service of that name.
#[must_use]
pub fn find(name: &str) -> Option<&'static Def> {
    EVERY.iter().copied().find(|def| def.name == name)
}
