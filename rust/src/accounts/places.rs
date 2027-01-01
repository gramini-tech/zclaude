//! Where Claude Code looks for what an account's folder signs in with: on a Mac the folder's item in
//! the Keychain and, where there is none, the file `.credentials.json`; on other systems the file.
//!
//! On a Mac the login lies in both. With the file alone, a Claude Code that notes the sign-in of an
//! MCP server moves all of it into the Keychain and deletes the file, and a window that is open on
//! the folder says "Not logged in" until it asks the Keychain again. Beside the login each place
//! keeps what Claude Code put there.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::model::credentials::{credential_account, parse_login};
use crate::model::env::Env;
use crate::model::keychain::{self, Keychain, KeychainError, OwnItem};
use crate::model::logger::keep_out;
use crate::model::paths::{claude_credential_service, unhex};
use crate::model::store::write_text_atomic;

/// The field with the login of the account.
pub(super) const LOGIN: &str = "claudeAiOauth";
/// The field by which the file says that the Keychain has its login too.
const IN_BOTH: &str = "cdeckInKeychain";

type Fields = Map<String, Value>;

/// The places of the folder `dir`.
pub(super) struct Places<'a, K> {
    pub dir: &'a str,
    pub env: &'a Env,
    pub kc: &'a K,
}

/// How far a login got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reached {
    All,
    /// The Keychain shuts this program out.
    File,
}

impl<K: Keychain> Places<'_, K> {
    /// The login that the folder has by itself: one that can be renewed.
    ///
    /// # Errors
    ///
    /// The Keychain shuts this program out, or failed.
    pub fn own_login(&self) -> Result<Option<String>, KeychainError> {
        let kept = self.item()?.filter(|text| is_own(text));
        Ok(kept.or_else(|| self.own_file()))
    }

    /// Whether it has one, as far as this program sees.
    ///
    /// # Errors
    ///
    /// The Keychain failed.
    pub fn has_its_own(&self) -> Result<bool, KeychainError> {
        match self.own_login() {
            Err(KeychainError::ShutOut(_)) => Ok(self.own_file().is_some()),
            own => Ok(own?.is_some()),
        }
    }

    /// Whether `login` lies in every place, as the file tells.
    pub fn have(&self, login: &Value) -> bool {
        let file = self.in_file();
        let is_everywhere = file.contains_key(IN_BOTH) || !self.has_item();
        is_everywhere && file.get(LOGIN) == Some(login)
    }

    /// Lay `login` in every place, or take out the one that is there.
    ///
    /// # Errors
    ///
    /// A place was not written.
    pub fn lay(&self, login: Option<&Value>) -> Result<Reached, String> {
        let file = self.in_file();
        // The item first: if this ends between the two, the file says that it has to be done again.
        let item = self.lay_in_item(login, &file);
        let mut wanted = with(file.clone(), login);
        if login.is_some() && item.is_ok() && self.has_item() {
            wanted.insert(IN_BOTH.to_owned(), Value::Bool(true));
        }
        if wanted != file {
            self.write_file(&wanted).map_err(|why| why.to_string())?;
        }
        match item {
            Err(KeychainError::ShutOut(_)) => Ok(Reached::File),
            item => item.map(|()| Reached::All).map_err(|why| why.to_string()),
        }
    }

    fn lay_in_item(&self, login: Option<&Value>, file: &Fields) -> Result<(), KeychainError> {
        let there = self.item()?.map(|text| fields(&text));
        if !self.has_item() || (there.is_none() && login.is_none()) {
            return Ok(());
        }
        let wanted = with(there.as_ref().unwrap_or(file).clone(), login);
        if there.as_ref() == Some(&wanted) {
            return Ok(());
        }
        let (item, account) = self.item_name()?;
        if wanted.is_empty() {
            return keychain::remove(self.kc, &item, &account).map(drop);
        }
        let text = in_ascii(&Value::Object(wanted).to_string());
        keychain::write(self.kc, &item, &account, &text)
    }

    fn write_file(&self, wanted: &Fields) -> std::io::Result<()> {
        let at = credentials_in(self.dir);
        if wanted.is_empty() {
            return std::fs::remove_file(at);
        }
        write_text_atomic(&at, &Value::Object(wanted.clone()).to_string(), 0o600)
    }

    fn has_item(&self) -> bool {
        keychain::claude_uses_keychain(self.env)
    }

    fn item_name(&self) -> Result<(OwnItem, String), KeychainError> {
        let service = claude_credential_service(Some(self.dir));
        Ok((OwnItem::new(&service)?, credential_account(self.env)))
    }

    fn item(&self) -> Result<Option<String>, KeychainError> {
        if !self.has_item() {
            return Ok(None);
        }
        let (item, account) = self.item_name()?;
        Ok(keychain::read(self.kc, &item, &account)?.map(as_written))
    }

    fn file(&self) -> Option<String> {
        std::fs::read_to_string(credentials_in(self.dir)).ok()
    }

    fn own_file(&self) -> Option<String> {
        self.file().filter(|text| is_own(text))
    }

    fn in_file(&self) -> Fields {
        self.file().map(|text| fields(&text)).unwrap_or_default()
    }
}

pub(super) fn credentials_in(dir: &str) -> PathBuf {
    Path::new(dir).join(".credentials.json")
}

fn is_own(text: &str) -> bool {
    parse_login(text).is_some_and(|login| login.refresh_token.is_some())
}

/// What `text` holds; nothing where Claude Code could not read it either.
fn fields(text: &str) -> Fields {
    serde_json::from_str(text).unwrap_or_default()
}

/// `held` with `login` in place of the one it had, and without what the file alone says.
fn with(mut held: Fields, login: Option<&Value>) -> Fields {
    held.remove(IN_BOTH);
    match login {
        Some(login) => held.insert(LOGIN.to_owned(), login.clone()),
        None => held.remove(LOGIN),
    };
    held
}

/// `security` prints an item that is not plain ASCII as hexadecimal digits.
fn as_written(printed: String) -> String {
    let bytes = unhex(&printed);
    let text = bytes.and_then(|bytes| String::from_utf8(bytes).ok());
    text.inspect(|text| keep_out(text)).unwrap_or(printed)
}

/// The same JSON, in which every other character is escaped.
fn in_ascii(json: &str) -> String {
    let mut units = [0; 2];
    json.chars().fold(String::new(), |mut text, c| {
        if c.is_ascii() {
            text.push(c);
        } else {
            let escaped = c.encode_utf16(&mut units).iter();
            text.extend(escaped.map(|unit| format!("\\u{unit:04x}")));
        }
        text
    })
}
