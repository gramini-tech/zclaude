//! Each profile's login as it was last read. One that cannot be read just now stands as it was: a
//! Keychain that is busy for a moment signs nobody out.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use super::Machine;
use crate::model::credentials::{Login, OAuth, ReadError, SystemSecurity, parse_login, read_login};

#[derive(Default)]
pub(super) struct LastRead(Mutex<HashMap<String, OAuth>>);

impl LastRead {
    /// The login of the config directory `dir`, by what came of reading it now.
    pub(super) fn after(
        &self,
        dir: &str,
        read: Result<Option<String>, ReadError>,
    ) -> Option<OAuth> {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match read {
            Ok(text) => {
                let login = text.as_deref().and_then(parse_login);
                match &login {
                    Some(login) => known.insert(dir.to_owned(), login.clone()),
                    None => known.remove(dir),
                };
                login
            }
            Err(error) => {
                let last = known.get(dir).cloned();
                let is_known = last.is_some();
                tracing::warn!(%error, is_known, "a login could not be read; the last one stands");
                last
            }
        }
    }
}

impl Machine {
    /// The login kept for a config directory.
    pub(super) fn login_in(&self, dir: &str) -> Option<OAuth> {
        let login = Login::Profile {
            canonical_dir: dir.to_owned(),
        };
        let read = read_login(&SystemSecurity, &login, &self.env);
        self.logins.after(dir, read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_that_cannot_be_read_stands_and_one_that_is_gone_does_not() {
        let logins = LastRead::default();
        let busy = || {
            Err(ReadError::Failed {
                service: "Claude Code-credentials".into(),
                detail: "security timed out".into(),
            })
        };
        let token = |login: Option<OAuth>| login.map(|login| login.access_token);
        assert_eq!(token(logins.after("a", busy())), None);
        let text = r#"{"claudeAiOauth":{"accessToken":"t1"}}"#;
        let one = || Some("t1".to_owned());
        assert_eq!(token(logins.after("a", Ok(Some(text.to_owned())))), one());
        assert_eq!(token(logins.after("a", busy())), one());
        assert_eq!(token(logins.after("b", busy())), None, "another's");
        assert_eq!(token(logins.after("a", Ok(None))), None);
        assert_eq!(token(logins.after("a", busy())), None, "signed out since");
    }
}
