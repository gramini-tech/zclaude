//! What a key looks like, as its maker prints it. Anything else that looks random may be a sum or an id.

use std::sync::LazyLock;

use regex::Regex;

static KEYS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"-----BEGIN (?:RSA |EC |OPENSSH |DSA |PGP )?PRIVATE KEY|\b(?:AKIA|ASIA)[0-9A-Z]{16}\b|\bgh[pousr]_[A-Za-z0-9]{36,}\b|\bgithub_pat_[A-Za-z0-9_]{36,}\b|\bxox[abposr]-[A-Za-z0-9-]{10,}\b|\bAIza[0-9A-Za-z_\-]{35}\b|\bsk-ant-[A-Za-z0-9_\-]{20,}\b|\bsk-(?:proj-)?[A-Za-z0-9]{32,}\b|\b[rs]k_live_[0-9A-Za-z]{20,}\b",
    )
    .ok()
});

/// Whether `text` holds one. A pattern that did not build finds one everywhere.
#[must_use]
pub fn is_in(text: &str) -> bool {
    KEYS.as_ref().is_none_or(|keys| keys.is_match(text))
}
