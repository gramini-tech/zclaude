//! The same on a Mac, where Claude Code asks the Keychain before the file.

use super::*;

/// A machine whose Keychain is open to cdeck.
struct Mac {
    desk: Desk,
    item: String,
}

impl Mac {
    fn new() -> Self {
        let mut desk = Desk::new();
        let home = desk.scratch.path("home");
        desk.scratch.env = Env::from_pairs([("HOME", home.to_str().unwrap()), ("USER", "me")]);
        desk.sign_in("t-1");
        let item = crate::model::paths::claude_credential_service(Some(&desk.dir));
        Self { desk, item }
    }

    fn write(&self, text: &str) {
        self.desk.kc.write(&self.item, "me", text).unwrap();
    }

    fn item(&self) -> Option<Value> {
        let text = self.desk.kc.read(&self.item, "me").unwrap()?;
        Some(serde_json::from_str(&text).unwrap())
    }

    /// The tokens in the Keychain and in the file.
    fn tokens(&self) -> (Value, Value) {
        let token = |login: Option<Value>| login.map_or(Value::Null, |l| l["accessToken"].clone());
        let in_item = self.item().map(|item| item["claudeAiOauth"].clone());
        (token(in_item), token(self.desk.login()))
    }

    fn shut(&self, is_shut: bool) {
        *self.desk.kc.shut_out.lock().unwrap() = is_shut;
    }

    fn calls(&self) -> usize {
        self.desk.kc.calls().len()
    }
}

/// Claude Code moves a login that is in the file alone, and signs the other windows out with it.
#[test]
fn the_token_lies_in_the_keychain_and_in_the_file() {
    let mac = Mac::new();
    for look in [Look::Quick, Look::Close] {
        assert_eq!(mac.desk.lay(look, SOMEBODY), Laid::Fleets);
        assert_eq!(mac.tokens(), (json!("t-1"), json!("t-1")));
    }
    let before = mac.calls();
    mac.desk.lay(Look::Quick, NOBODY);
    assert_eq!(mac.calls(), before, "a quick look asks no Keychain");
    mac.desk.sign_in("t-2");
    mac.desk.lay(Look::Quick, SOMEBODY);
    assert_eq!(mac.tokens(), (json!("t-2"), json!("t-2")));
    // A folder of the version before has the file alone.
    mac.desk.kc.remove(&mac.item, "me").unwrap();
    let file = json!({ "claudeAiOauth": mac.desk.login() });
    put(&credentials_in(&mac.desk.dir), &file.to_string());
    mac.desk.lay(Look::Quick, SOMEBODY);
    assert_eq!(mac.tokens(), (json!("t-2"), json!("t-2")));
}

#[test]
fn a_sign_in_to_an_mcp_server_outlives_renewals_and_the_account() {
    let mac = Mac::new();
    let noted = json!({ "docs": "signed-in at the Caf\u{e9} \u{1f511}" });
    // `security` prints what is not plain ASCII as digits.
    let item = json!({ "mcpOAuth": noted, "claudeAiOauth": {} }).to_string();
    mac.write(&crate::model::paths::hex(item.as_bytes()));
    mac.desk.lay(Look::Quick, SOMEBODY);
    assert_eq!(mac.tokens().0, json!("t-1"));
    let text = mac.desk.kc.read(&mac.item, "me").unwrap().unwrap();
    assert!(text.is_ascii(), "it reads back as it was written: {text}");
    assert_eq!(mac.item().unwrap()["mcpOAuth"], noted);
    let key = crate::fleet::entries::Kind::Login.of("work");
    let store = crate::fleet::store::Store::of(&mac.desk.scratch.home).unwrap();
    store.change(|_| vec![(key, None)]).unwrap();
    assert_eq!(mac.desk.lay(Look::Quick, SOMEBODY), Laid::Nothing);
    assert_eq!(mac.item(), Some(json!({ "mcpOAuth": noted })));
    assert!(!credentials_in(&mac.desk.dir).exists());
}

#[test]
fn signed_out_everywhere_is_signed_out_of_the_keychain() {
    let mac = Mac::new();
    mac.desk.lay(Look::Quick, NOBODY);
    let key = crate::fleet::entries::Kind::Login.of("work");
    let store = crate::fleet::store::Store::of(&mac.desk.scratch.home).unwrap();
    store.change(|_| vec![(key, None)]).unwrap();
    assert_eq!(mac.desk.lay(Look::Quick, NOBODY), Laid::Nothing);
    assert_eq!(mac.item(), None);
}

#[test]
fn a_login_made_in_a_window_is_replaced_in_the_keychain_at_the_next_start() {
    let mac = Mac::new();
    mac.desk.lay(Look::Quick, NOBODY);
    mac.write(&own_text("mine"));
    assert_eq!(mac.desk.lay(Look::Close, SOMEBODY), Laid::InUse);
    assert_eq!(mac.tokens().0, json!("mine"));
    assert_eq!(mac.desk.lay(Look::Close, NOBODY), Laid::InPlaceOfItsOwn);
    assert_eq!(mac.tokens(), (json!("t-1"), json!("t-1")));
}

#[test]
fn a_keychain_that_is_shut_gets_the_token_when_it_opens() {
    let mac = Mac::new();
    mac.desk.lay(Look::Quick, NOBODY);
    mac.shut(true);
    mac.desk.sign_in("t-2");
    let why = mac.desk.try_to_lay(Look::Quick, SOMEBODY).unwrap_err();
    assert!(why.contains("Keychain is shut"), "{why}");
    assert_eq!(mac.desk.token(), "t-2", "a start over ssh reads the file");
    assert_eq!(mac.desk.lay(Look::Close, NOBODY), Laid::Fleets);
    let places = Folders {
        home: &mac.desk.scratch.home,
        env: &mac.desk.scratch.env,
        kc: &mac.desk.kc,
    };
    let own = places.places(&mac.desk.dir).own_login();
    assert!(own.is_err(), "shut is not empty");
    mac.shut(false);
    assert_eq!(mac.tokens().0, json!("t-1"));
    mac.desk.lay(Look::Quick, SOMEBODY);
    assert_eq!(mac.tokens(), (json!("t-2"), json!("t-2")));
}
