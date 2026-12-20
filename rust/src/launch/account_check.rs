//! Is a profile still the account it was bound to (profiles/commands/launch.js
//! `reportAccount`, binding.js `accountState`)? A profile's login can change
//! from outside zclaude (`/login` inside a session, a plain `claude` in its
//! directory), and a profile running as another account makes its usage row,
//! plan size and every rotation decision describe someone else (owner, 20 Dec
//! 2026: wrong accounts are never linked to profiles). A launch that finds the
//! login drifted refuses.
//!
//! Node also puts the profile's own login back from a shadow copy when it has
//! one; that writes a login, so it stays with the accounts area, and here a
//! drifted profile is always refused with the way to repair it.

use crate::model::cli::CliError;
use crate::model::registry::Binding;
use serde_json::Value;

use crate::launch::identity;
use crate::launch::prepare::{LoginRecord, Provider};

#[derive(Debug, PartialEq, Eq)]
pub enum AccountState {
    Unbound,
    Matches,
    Drifted(Binding),
    /// Signed out or unreadable: nothing to compare, never read as drifted.
    Unknown,
}

fn found_binding(block: &Value) -> Option<Binding> {
    let text = |field: &str| block.get(field).and_then(Value::as_str).map(str::to_owned);
    Some(Binding {
        account_uuid: text("accountUuid").filter(|s| !s.is_empty())?,
        organization_uuid: text("organizationUuid").filter(|s| !s.is_empty())?,
        email: text("emailAddress"),
        organization: text("organizationName"),
        bound_at: None,
    })
}

/// How a profile's stored login stands against its binding.
#[must_use]
pub fn account_state(bound: Option<&Binding>, identity: Option<&Value>) -> AccountState {
    let Some(bound) = bound else {
        return AccountState::Unbound;
    };
    let Some(found) = identity.and_then(found_binding) else {
        return AccountState::Unknown;
    };
    if bound.same_account(&found) {
        AccountState::Matches
    } else {
        AccountState::Drifted(found)
    }
}

/// A binding as a person reads it: the address, then the organisation when it says something.
#[must_use]
pub fn describe_binding(binding: &Binding) -> String {
    let Some(email) = &binding.email else {
        return format!(
            "account {}",
            binding.account_uuid.chars().take(8).collect::<String>()
        );
    };
    match &binding.organization {
        Some(org) if *org == format!("{email}'s Organization") => format!("{email} · personal"),
        Some(org) => format!("{email} · {org}"),
        None => email.clone(),
    }
}

/// Refuse to run a profile as the wrong account.
pub fn check_account(record: &LoginRecord) -> Result<(), CliError> {
    if record.provider != Provider::Anthropic {
        return Ok(());
    }
    let block = identity::identity_block(&identity::config_file_in(&record.dir));
    let AccountState::Drifted(found) = account_state(record.bound.as_ref(), block.as_ref()) else {
        return Ok(());
    };
    let Some(bound) = &record.bound else {
        return Ok(());
    };
    Err(CliError::usage(format!(
        "\"{}\" is for {}, but its login is now {}.",
        record.name,
        describe_binding(bound),
        describe_binding(&found)
    ))
    .with_hint(format!(
        "`zclaude account login {0}` signs it back in as the right one; for {1}, add a profile of its own: `zclaude account add <name>`.",
        record.name,
        describe_binding(&found)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::share::Share;

    fn binding(account: &str, org: &str) -> Binding {
        Binding {
            account_uuid: account.into(),
            organization_uuid: org.into(),
            email: Some("me@x".into()),
            organization: Some("Acme".into()),
            bound_at: None,
        }
    }

    fn identity(account: &str, org: &str) -> Value {
        serde_json::json!({"accountUuid": account, "organizationUuid": org, "emailAddress": "me@x", "organizationName": "Other"})
    }

    #[test]
    fn the_four_states() {
        let bound = binding("a", "o");
        assert_eq!(
            account_state(None, Some(&identity("a", "o"))),
            AccountState::Unbound
        );
        assert_eq!(account_state(Some(&bound), None), AccountState::Unknown);
        assert_eq!(
            account_state(
                Some(&bound),
                Some(&serde_json::json!({"emailAddress": "x"}))
            ),
            AccountState::Unknown
        );
        assert_eq!(
            account_state(Some(&bound), Some(&identity("a", "o"))),
            AccountState::Matches
        );
        assert!(
            matches!(
                account_state(Some(&bound), Some(&identity("a", "other-org"))),
                AccountState::Drifted(_)
            ),
            "one address, two organisations"
        );
    }

    #[test]
    fn a_drifted_profile_is_refused_by_name_and_a_signed_out_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let record = LoginRecord {
            name: "work".into(),
            provider: Provider::Anthropic,
            dir: dir.path().to_string_lossy().into_owned(),
            share: Share {
                config: false,
                history: false,
            },
            bound: Some(binding("a", "o")),
        };
        assert!(check_account(&record).is_ok(), "no config file: signed out");
        std::fs::write(
            dir.path().join(".claude.json"),
            serde_json::json!({"oauthAccount": identity("a", "o2")}).to_string(),
        )
        .unwrap();
        let error = check_account(&record).unwrap_err();
        assert!(
            error
                .message
                .contains("\"work\" is for me@x · Acme, but its login is now me@x · Other")
        );
        assert!(error.hint.unwrap().contains("zclaude account login work"));
    }

    #[test]
    fn labels_say_personal_for_the_default_organisation() {
        let mut b = binding("a", "o");
        b.organization = Some("me@x's Organization".into());
        assert_eq!(describe_binding(&b), "me@x · personal");
        b.email = None;
        assert_eq!(describe_binding(&b), "account a");
    }
}
