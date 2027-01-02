//! The areas that a log line is filed under.

/// The subsystems a log line can be filed under; a filter naming anything else is reported.
pub const CATEGORIES: [&str; 43] = [
    "cli",
    "config",
    "profile",
    "auth",
    "callback",
    "provision",
    "store",
    "zai",
    "swap",
    "usage",
    "renew",
    "http",
    "claude",
    "console",
    "auto",
    "sessions",
    "vscode",
    "router",
    "self",
    "accounts",
    "launch",
    "ops",
    "service",
    "link",
    "host",
    "core",
    "update",
    "daemon",
    "acp",
    "agui",
    "clock",
    "deck",
    "former",
    "harness",
    "house",
    "inbox",
    "mirror",
    "native",
    "phone",
    "providers",
    "session",
    "shared",
    "terminal",
];

/// The category an event is filed under, or `None` for another crate's event: a named
/// category as its target (`target: "auth"`), else the area of the module it came from
/// (`cdeck::router::server` is `router`; `model` and `admin` keep the names they had as
/// crates, `core` and `self`), and the binary's own `cli`.
pub(super) fn category_of(target: &str) -> Option<String> {
    if CATEGORIES.contains(&target) {
        return Some(target.to_owned());
    }
    let mut parts = target.split("::");
    if parts.next() != Some("cdeck") {
        return None;
    }
    let area = match parts.next() {
        Some("model") => "core",
        Some("admin") => "self",
        Some(area) if CATEGORIES.contains(&area) => area,
        // The binary itself (`cdeck`), or a module that is no area.
        _ => "cli",
    };
    Some(area.to_owned())
}
