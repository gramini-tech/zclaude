//! The long-running services cdeck asks the operating system to keep:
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

pub const SYNC: Def = Def {
    name: "sync",
    label: "dev.cdeck.sync",
    unit: "cdeck-sync.service",
    description: "cdeck sync: keeps this machine's profiles in step with your other machines",
    args: &["sync", "watch"],
    log_name: "sync.log",
};

/// Started on demand, exits when idle.
pub const KEYS: Def = Def {
    name: "keys",
    label: "dev.cdeck.keys",
    unit: "cdeck-keys.service",
    description: "cdeck keys: sync's Keychain secrets for commands in an SSH session",
    args: &["sync", "keys"],
    log_name: "keys.log",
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

/// The services of any machine, in the order `setup services` lists them.
pub const SERVICES: [&Def; 3] = [&ROUTER, &SYNC, &KEYS];

/// Every service that this machine may have.
pub const EVERY: &[&Def] = if cfg!(windows) {
    &[&ROUTER, &SYNC, &KEYS, &WSL]
} else {
    &SERVICES
};

/// Where the renewal schedule goes under each system's scheduler.
#[derive(Debug, PartialEq, Eq)]
pub struct Schedule {
    pub label: &'static str,
    pub timer: &'static str,
    pub service: &'static str,
    /// The end of its crontab line.
    pub marker: &'static str,
}
pub const RENEW: Schedule = Schedule {
    label: "dev.cdeck.renew",
    timer: "cdeck-renew.timer",
    service: "cdeck-renew.service",
    marker: "# cdeck renew",
};
/// What the schedule runs.
pub const RENEW_ARGS: [&str; 2] = ["self", "renew"];
/// An hour. A run refreshes only the tokens inside `renew::HORIZON_MS` (two hours), so a
/// token is still refreshed once, as it nears its end, and no rotation is spent twice; the
/// interval must stay inside the horizon or a token can expire between two runs. Six hours
/// (Node's, kept until 21 Dec) let a token lapse four hours after the cut-over.
pub const RENEW_INTERVAL_SECS: u64 = 60 * 60;
#[allow(clippy::cast_precision_loss)] // an hour in seconds is exact in f64
pub const RENEW_INTERVAL_MS: f64 = (RENEW_INTERVAL_SECS as f64) * 1000.0;
const _: () = assert!(
    RENEW_INTERVAL_MS < crate::service::renew::HORIZON_MS,
    "the renewal must run more often than its horizon"
);

/// How often the renewal runs, in words ("every hour", "every 6 hours").
#[must_use]
pub fn renew_cadence() -> String {
    match RENEW_INTERVAL_SECS / 3600 {
        1 => "every hour".to_owned(),
        hours => format!("every {hours} hours"),
    }
}

/// The service a name or a sync/keys alias picks.
#[must_use]
pub fn find(name: &str) -> Option<&'static Def> {
    SERVICES.iter().copied().find(|d| d.name == name)
}
