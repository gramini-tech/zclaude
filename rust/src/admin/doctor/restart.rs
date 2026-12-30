//! Whether cdeck comes back by itself after this machine restarts. launchd starts a person's
//! services when that person signs in at the screen, and the Keychain with the logins opens
//! then too, so a Mac that nobody sits at leaves the deck until somebody does. Linux has
//! lingering for this (`service::manager`).

use serde_json::Value;

use super::check;
use crate::service::manager::{Platform, Run};

const LOGIN_WINDOW: &str = "/Library/Preferences/com.apple.loginwindow";

/// The check, on a Mac without a battery; a laptop is signed in to by whoever opens it.
pub fn after_restart(run: &dyn Run, platform: Platform) -> Option<Value> {
    if platform != Platform::Darwin {
        return None;
    }
    let power = run.run("pmset", &["-g", "batt"], None);
    if !power.ok || power.stdout.contains("InternalBattery") {
        return None;
    }
    let signs_in = run.run("defaults", &["read", LOGIN_WINDOW, "autoLoginUser"], None);
    Some(if signs_in.ok && !signs_in.stdout.trim().is_empty() {
        check("restart", "ok", "this Mac signs in by itself", None)
    } else {
        check(
            "restart",
            "warn",
            "after a restart cdeck waits until somebody signs in at this Mac's screen",
            Some(
                "`sudo sysadminctl -autologin set -userName $USER -password -` lets it sign in by itself. Whoever stands at it is then signed in too, and FileVault has to be off.",
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::manager::fake::Fake;

    fn status(power: &str, user: Option<&str>, platform: Platform) -> Option<String> {
        let run = Fake::default();
        run.answer(&["batt"], Fake::ok(power));
        run.answer(
            &["autoLoginUser"],
            user.map_or_else(|| Fake::failed(1, "Could not find key"), Fake::ok),
        );
        let entry = after_restart(&run, platform)?;
        entry.get("status")?.as_str().map(str::to_owned)
    }

    #[test]
    fn a_mac_that_nobody_sits_at_is_warned_about_until_it_signs_in_by_itself() {
        let desk = "Now drawing from 'AC Power'\n";
        let laptop = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged;\n";
        assert_eq!(
            status(desk, None, Platform::Darwin).as_deref(),
            Some("warn")
        );
        assert_eq!(
            status(desk, Some("ada\n"), Platform::Darwin).as_deref(),
            Some("ok")
        );
        assert_eq!(status(laptop, None, Platform::Darwin), None);
        assert_eq!(status(desk, None, Platform::Linux), None);
    }
}
