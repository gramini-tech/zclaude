use serde_json::{Value, json};

use super::*;
use crate::accounts::oauth::store::signed_in;
use crate::accounts::store::patch_state;
use crate::accounts::support;
use crate::accounts::test_support::{Scratch, add, claude_login, identity, own_text, put};
use crate::model::keychain::fake::Memory;

const NOBODY: &dyn Fn(&str) -> bool = &|_| false;
const SOMEBODY: &dyn Fn(&str) -> bool = &|_| true;

/// The account `work` on a machine whose old logins are taken over.
struct Desk {
    scratch: Scratch,
    kc: Memory,
    dir: String,
}

impl Desk {
    fn new() -> Self {
        let scratch = Scratch::new();
        let made = add(&scratch, "work", "anthropic", &json!({}));
        let dir = made["login"]["dir"].as_str().unwrap().to_owned();
        patch_state(&scratch.home, &json!({ "ownLogins": [] })).unwrap();
        let kc = Memory::default();
        Self { scratch, kc, dir }
    }

    /// The fleet's sign-in is another one from now on.
    fn sign_in(&self, token: &str) {
        signed_in(&self.scratch.home, "work", &claude_login(token, "a", "o")).unwrap();
    }

    fn lay(&self, look: Look, is_in_use: &dyn Fn(&str) -> bool) -> Laid {
        let folders = Folders {
            home: &self.scratch.home,
            env: &self.scratch.env,
            kc: &self.kc,
        };
        let registry = support::registry(&self.scratch.home);
        folders
            .lay(registry.get("work").unwrap(), look, is_in_use)
            .unwrap()
    }

    fn login(&self) -> Option<Value> {
        let text = std::fs::read_to_string(credentials_in(&self.dir)).ok()?;
        serde_json::from_str::<Value>(&text)
            .unwrap()
            .get("claudeAiOauth")
            .cloned()
    }

    /// Somebody types `/login` in a window.
    fn signs_in_by_itself(&self, token: &str) {
        put(&credentials_in(&self.dir), &own_text(token));
    }

    fn token(&self) -> String {
        self.login().unwrap()["accessToken"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

#[test]
fn a_folder_has_the_fleets_token_and_nothing_that_renews_it() {
    let desk = Desk::new();
    desk.sign_in("t-1");
    assert_eq!(desk.lay(Look::Quick, NOBODY), Laid::Fleets);
    let expected = json!({ "accessToken": "t-1", "expiresAt": 4_000_000_000_000_i64,
        "scopes": ["user:inference", "user:profile"], "subscriptionType": "max",
        "rateLimitTier": "default_claude_max_20x" });
    assert_eq!(desk.login(), Some(expected));
    let named = block_in(&config_file_in(&desk.dir)).unwrap();
    assert_eq!(named, identity("a", "o"), "whose it is");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(credentials_in(&desk.dir))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Renewed: the next look brings it, also under an open window.
    desk.sign_in("t-2");
    assert_eq!(desk.lay(Look::Quick, SOMEBODY), Laid::Fleets);
    assert_eq!(desk.token(), "t-2");
}

#[test]
fn a_login_made_in_a_window_lasts_as_long_as_the_window() {
    let desk = Desk::new();
    desk.sign_in("t-1");
    desk.lay(Look::Quick, NOBODY);
    desk.signs_in_by_itself("mine");
    assert_eq!(desk.lay(Look::Close, SOMEBODY), Laid::InUse);
    assert_eq!(desk.token(), "mine");
    assert_eq!(desk.lay(Look::Close, NOBODY), Laid::InPlaceOfItsOwn);
    assert_eq!(desk.token(), "t-1");
    let said = words(Laid::InPlaceOfItsOwn, "work").unwrap();
    assert!(said.contains("cdeck account login work"), "{said}");
}

#[test]
fn an_old_login_that_is_not_taken_over_yet_stays() {
    let desk = Desk::new();
    desk.sign_in("t-1");
    desk.signs_in_by_itself("old");
    for left in [json!(["work"]), Value::Null] {
        patch_state(&desk.scratch.home, &json!({ "ownLogins": left })).unwrap();
        assert_eq!(desk.lay(Look::Close, NOBODY), Laid::InUse);
        assert_eq!(desk.token(), "old");
    }
}

#[test]
fn signed_out_of_the_fleet_is_signed_out_of_the_folder_but_not_of_a_login_of_its_own() {
    let desk = Desk::new();
    assert_eq!(desk.lay(Look::Quick, NOBODY), Laid::Nothing);
    desk.sign_in("t-1");
    desk.lay(Look::Quick, NOBODY);
    let key = crate::fleet::entries::Kind::Login.of("work");
    let store = crate::fleet::store::Store::of(&desk.scratch.home).unwrap();
    store.change(|_| vec![(key, None)]).unwrap();
    assert_eq!(desk.lay(Look::Quick, SOMEBODY), Laid::Nothing);
    assert_eq!(desk.login(), None);
    desk.signs_in_by_itself("mine");
    assert_eq!(desk.lay(Look::Close, NOBODY), Laid::Own);
    assert_eq!(desk.token(), "mine");
}

#[test]
fn a_folder_tells_by_which_login_claude_code_goes() {
    let desk = Desk::new();
    assert_eq!(way_of(&desk.dir, 0), None);
    desk.signs_in_by_itself("mine");
    assert_eq!(way_of(&desk.dir, 0), Some(Way::Own));
    let desk = Desk::new();
    desk.sign_in("t-1");
    desk.lay(Look::Quick, NOBODY);
    assert_eq!(way_of(&desk.dir, 0), Some(Way::Fleets));
    assert_eq!(way_of(&desk.dir, i64::MAX), Some(Way::Ended));
}

#[cfg(target_os = "macos")]
#[test]
fn a_login_made_in_a_window_is_taken_out_of_the_keychain_at_the_next_start() {
    let mut desk = Desk::new();
    let home = desk.scratch.path("home");
    desk.scratch.env = Env::from_pairs([("HOME", home.to_str().unwrap()), ("USER", "me")]);
    desk.sign_in("t-1");
    desk.lay(Look::Quick, NOBODY);
    let item = crate::model::paths::claude_credential_service(Some(&desk.dir));
    let account = crate::model::credentials::credential_account(&desk.scratch.env);
    desk.kc.write(&item, &account, &own_text("mine")).unwrap();
    let before = desk.kc.calls().len();
    assert_eq!(desk.lay(Look::Quick, NOBODY), Laid::Fleets);
    assert_eq!(
        desk.kc.calls().len(),
        before,
        "a quick look asks no Keychain"
    );
    assert_eq!(desk.lay(Look::Close, SOMEBODY), Laid::InUse);
    assert_eq!(desk.lay(Look::Close, NOBODY), Laid::InPlaceOfItsOwn);
    assert_eq!(desk.kc.read(&item, &account).unwrap(), None);
    *desk.kc.shut_out.lock().unwrap() = true;
    let folders = Folders {
        home: &desk.scratch.home,
        env: &desk.scratch.env,
        kc: &desk.kc,
    };
    assert!(
        own_login(folders.env, folders.kc, &desk.dir).is_err(),
        "shut is not empty"
    );
}
