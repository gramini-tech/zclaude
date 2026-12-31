//! A sign-in that cdeck ran itself, as the fleet's store has it: one for all its machines, under
//! the account's name.

use serde_json::{Value, json};

use super::login::Login;
use super::{Fault, pkce};
use crate::accounts::store::{patch_state, read_state};
use crate::fleet::entries::{self, Kind, NEVER};
use crate::fleet::logins::{self, Signed};
use crate::model::paths::Home;
use crate::model::time::now_ms;

/// The field of `state.json` with this machine's id at `OpenAI`.
const HOST_ID: &str = "hostId";

/// What the store has of the account `name`, and the login in it.
///
/// # Errors
///
/// The store does not open, or what it holds is no sign-in: neither is taken for "not signed in".
pub fn load(home: &Home, name: &str) -> Result<Option<(entries::Login, Login)>, String> {
    let kept = logins::kept(home, &Kind::Login.of(name)).map_err(|why| why.to_string())?;
    let read = |kept: entries::Login| {
        let login = Login::of(&kept.grant)
            .map_err(|why| format!("the kept sign-in is not read ({why}); sign in again"))?;
        Ok((kept, login))
    };
    kept.map(read).transpose()
}

/// Keep what a sign-in ended with.
///
/// # Errors
///
/// The store was not written.
pub fn signed_in(home: &Home, name: &str, login: &Login) -> Result<(), String> {
    // One that can be renewed and does not say when its token ends is renewed now.
    let unsaid = login.refresh_token.as_ref().map_or(NEVER, |_| now_ms());
    let signed = Signed {
        grant: serde_json::to_value(login).map_err(|why| why.to_string())?,
        until_ms: login.expires_at_ms.unwrap_or(unsaid),
        claim: None,
    };
    let done = logins::sign_in(home, &Kind::Login.of(name), signed);
    done.map_err(|why| why.to_string())
}

impl Login {
    /// The login in `grant`.
    ///
    /// # Errors
    ///
    /// It is of another shape.
    pub fn of(grant: &Value) -> serde_json::Result<Self> {
        let login: Self = serde_json::from_value(grant.clone())?;
        crate::model::logger::keep_out(&grant.to_string());
        Ok(login)
    }
}

/// This machine's id at `OpenAI`: random, and saved before the first sign-in sends it, so every
/// later one names the same machine.
///
/// # Errors
///
/// It could not be drawn or saved.
pub fn host_id(home: &Home) -> Result<String, Fault> {
    if let Some(kept) = read_state(home).get(HOST_ID).and_then(|id| id.as_str()) {
        return Ok(kept.to_owned());
    }
    let id = format!("urn:uuid:{}", pkce::uuid()?);
    patch_state(home, &json!({ HOST_ID: id }))
        .map_err(|e| Fault::Later(format!("this machine's id was not saved ({e})")))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_has_one_id() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let first = host_id(&home).unwrap();
        assert!(first.starts_with("urn:uuid:"));
        assert_eq!(host_id(&home).unwrap(), first);
    }
}
