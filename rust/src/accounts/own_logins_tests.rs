use super::*;
use crate::accounts::identity::write_identity_block;
use crate::accounts::oauth::store::load;
use crate::accounts::test_support::{Scratch, add, claude_login, identity, own_text, put};
use crate::fleet::entries::{self, Key};
use crate::model::keychain::fake::Memory;

/// The accounts of a machine as the version before left them, each with its own login.
struct Before {
    scratch: Scratch,
    kc: Memory,
}

impl Before {
    fn new(names: &[&str]) -> Self {
        let scratch = Scratch::new();
        for name in names {
            let made = add(&scratch, name, "anthropic", &json!({}));
            let dir = made["login"]["dir"].as_str().unwrap();
            put(
                &std::path::Path::new(dir).join(".credentials.json"),
                &own_text(name),
            );
            write_identity_block(dir, Some(&identity(name, "o"))).unwrap();
        }
        patch_state(&scratch.home, &json!({ LEFT: names })).unwrap();
        let kc = Memory::default();
        Self { scratch, kc }
    }

    fn keep(&self, in_use: &str) -> (Vec<String>, bool) {
        let folders = Folders {
            home: &self.scratch.home,
            env: &self.scratch.env,
            kc: &self.kc,
        };
        let registry = crate::accounts::support::registry(&self.scratch.home);
        folders.keep(&registry, &|name| name == in_use)
    }

    /// The token that the fleet has for `name`.
    fn token(&self, name: &str) -> Option<String> {
        let kept = load(&self.scratch.home, name).unwrap();
        kept.map(|(_, login)| login.access_token)
    }

    fn folder(&self, name: &str) -> String {
        let root = self.scratch.home.profile_root(name).unwrap();
        std::fs::read_to_string(root.join("home/.credentials.json")).unwrap_or_default()
    }

    fn aside(&self, name: &str) -> Option<String> {
        let at = self
            .scratch
            .home
            .root()
            .join(format!("before-fleet/{name}.age"));
        let keys = Keys::of(&self.scratch.home).unwrap();
        let old = age::open(&std::fs::read(at).ok()?, &keys.identity).unwrap();
        Some(String::from_utf8(old).unwrap())
    }
}

#[test]
fn an_old_login_becomes_the_fleets_when_no_window_uses_it() {
    let before = Before::new(&["work", "desk"]);
    assert_eq!(
        before.keep("desk"),
        (vec![], true),
        "one window is open still"
    );
    assert_eq!(before.token("work").as_deref(), Some("work"));
    assert!(
        !before.folder("work").contains("work-renews"),
        "what renews it is the fleet's alone"
    );
    assert_eq!(before.aside("work"), Some(own_text("work")));
    assert_eq!(before.token("desk"), None);
    assert_eq!(before.folder("desk"), own_text("desk"));
    assert_eq!(before.keep(""), (vec![], false));
    assert_eq!(before.token("desk").as_deref(), Some("desk"));
    assert_eq!(read_state(&before.scratch.home)[LEFT], json!([]));
}

#[test]
fn a_sign_in_that_the_fleet_has_or_ended_goes_before_an_old_login() {
    let before = Before::new(&["work"]);
    let key: Key = Kind::Login.of("work");
    let store = Store::of(&before.scratch.home).unwrap();
    // Signed in once, and out.
    let signed = claude_login("theirs", "a", "o");
    crate::accounts::oauth::store::signed_in(&before.scratch.home, "work", &signed).unwrap();
    store.change(|_| vec![(key.clone(), None)]).unwrap();
    assert_eq!(before.keep(""), (vec![], false));
    let held = store.held().unwrap();
    assert_eq!(held.entries.get::<entries::Login>(&key), None);
    assert_eq!(before.aside("work"), Some(own_text("work")));
}

#[test]
fn the_login_of_the_persons_own_claude_is_never_the_fleets() {
    let before = Before::new(&["work"]);
    let own = before.scratch.path("home/.claude/.credentials.json");
    put(&own, &own_text("work"));
    before.keep("");
    assert_eq!(before.token("work"), None);
    assert_eq!(std::fs::read_to_string(own).unwrap(), own_text("work"));
}

#[test]
fn nothing_is_touched_before_the_keys_are_taken_over() {
    let before = Before::new(&["work"]);
    patch_state(&before.scratch.home, &json!({ LEFT: null })).unwrap();
    assert_eq!(before.keep(""), (vec![], true));
    assert_eq!(before.folder("work"), own_text("work"));
}
