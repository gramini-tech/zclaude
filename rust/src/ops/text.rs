//! How a usage reading is said: the one vocabulary of states (Node's
//! usage/text.js). The usage table, the sign-in hint and the router's ranking
//! all read the states from here.

/// What a row says for a state that carries no numbers; `None` for `ok`,
/// `stale` and anything else that does carry them.
#[must_use]
pub fn state_text(state: &str) -> Option<&'static str> {
    Some(match state {
        "unauthorized" => "sign in to see usage",
        "dead" => "login expired",
        // The access token is spent and something else (Claude Code, a live
        // session) renews it; zclaude does not race it.
        "stale-token" => "access token expired; Claude Code renews it",
        "throttled" => "usage rate limited, try again shortly",
        "offline" | "error" => "usage unavailable",
        "unknown" => "",
        _ => return None,
    })
}

/// The states a sign-in fixes, and nothing else does: they settle the question
/// (last week's numbers are no better an answer), and the router passes over such an account.
#[must_use]
pub fn signed_out(state: &str) -> bool {
    matches!(state, "unauthorized" | "dead")
}

/// What to do about a signed-out login.
#[derive(Debug, PartialEq, Eq)]
pub struct SignInHint {
    pub why: &'static str,
    pub how: String,
}

/// The hint for a signed-out reading: a registered profile is signed in by
/// name; the default login belongs to Claude Code, which asks for itself.
#[must_use]
pub fn sign_in_hint(state: &str, profile: &str, builtin: bool) -> Option<SignInHint> {
    if !signed_out(state) {
        return None;
    }
    let why = state_text(state)?;
    let how = if builtin {
        "launch it; Claude Code asks for a login itself".to_owned()
    } else {
        format!("run `zclaude account login {profile}`")
    };
    Some(SignInHint { why, how })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_signed_out_states_offer_a_sign_in() {
        assert_eq!(sign_in_hint("ok", "work", false), None);
        assert_eq!(sign_in_hint("throttled", "work", false), None);
        let hint = sign_in_hint("dead", "work", false).unwrap();
        assert_eq!(hint.why, "login expired");
        assert_eq!(hint.how, "run `zclaude account login work`");
        let default = sign_in_hint("unauthorized", "claude", true).unwrap();
        assert_eq!(
            default.how,
            "launch it; Claude Code asks for a login itself"
        );
    }

    #[test]
    fn numbers_carrying_states_have_no_text() {
        assert_eq!(state_text("ok"), None);
        assert_eq!(state_text("stale"), None);
        assert_eq!(state_text("unknown"), Some(""));
    }
}
