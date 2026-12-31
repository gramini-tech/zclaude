use std::path::PathBuf;

use serde_json::json;

use super::*;
use crate::accounts::record;
use crate::accounts::test_support::{Scratch, call, session_on};
use crate::fleet::members::Member;
use crate::fleet::who::account_of;
use crate::model::active::Accounts;

struct Machine {
    of: Scratch,
}

fn machine() -> Machine {
    let of = Scratch::new();
    std::fs::create_dir_all(of.path("home")).unwrap();
    Machine { of }
}

/// Whose account it is, in a record.
fn person(who: &str) -> Value {
    json!({ "provider": "anthropic", "login": { "share": { "config": true, "history": false },
        "account": { "accountUuid": who, "organizationUuid": "o" } } })
}

impl Machine {
    fn ctx<T>(&self, work: impl FnOnce(&Ctx<'_>) -> T) -> T {
        work(&Ctx {
            home: &self.of.home,
            env: &self.of.env,
            emit: &|_| {},
        })
    }

    fn store(&self) -> Store {
        Store::of(&self.of.home).unwrap()
    }

    fn settles(&self) -> Settled {
        self.ctx(settle).unwrap()
    }

    fn add(&self, name: &str, record: &Value) {
        let record = record.as_object().unwrap();
        self.ctx(|ctx| record::hold(ctx, name, record)).unwrap();
    }

    fn asks(&self, method: &str, path: &str, body: Value) {
        call(&self.of, method, path, body).0.unwrap();
    }

    fn chooses(&self, account: &str, folder: &str) {
        let cwd = support::cwd();
        std::fs::create_dir_all(self.of.path(&format!("home/{folder}"))).unwrap();
        let folder = self.folder(folder);
        active::set_active(&self.of.home, account, "now", &cwd).unwrap();
        active::set_pin(&self.of.home, &folder, Some(account), &cwd).unwrap();
    }

    fn folder(&self, name: &str) -> String {
        let folder = self.of.path(&format!("home/{name}"));
        active::real_folder(&folder.to_string_lossy(), &support::cwd())
    }

    /// The accounts here, each with who it is.
    fn has(&self) -> Vec<String> {
        let registry = support::registry(&self.of.home);
        let who = |one| account_of(&record::portable(one), None).unwrap_or_default();
        let all = registry.sorted().into_iter();
        all.map(|one| format!("{} {}", one.name, who(one).trim_end_matches("|o")))
            .collect()
    }

    fn dir_of(&self, name: &str) -> Option<PathBuf> {
        let registry = support::registry(&self.of.home);
        registry.get(name)?.dir().map(PathBuf::from)
    }

    fn chosen(&self) -> Accounts {
        Accounts::read(&self.of.home, &support::cwd())
    }

    /// Let `new` in, as `cdeck fleet add` does.
    fn lets_in(&self, new: &Self) {
        let (mine, its) = (self.store(), new.store());
        let fleet = mine.held().unwrap().head.fleet;
        let member = its.held().unwrap().entries.member(&its.keys.id).unwrap();
        let member = member.let_in_by(&mine.keys, &fleet).unwrap();
        let change = (Kind::Member.of(&*its.keys.id), Some(json!(member)));
        mine.change(|_| vec![change]).unwrap();
        mine.lead(1, Entries::default()).unwrap();
        let sealed = mine.sealed().unwrap();
        new.ctx(|ctx| join(ctx, &sealed, &mine.keys.line)).unwrap();
    }

    /// Both settle until neither has anything for the other; this one leads.
    fn agrees_with(&self, other: &Self) {
        for _ in 0..2 {
            other.settles();
            let (mine, its) = (self.store(), other.store());
            let sent = its.held().unwrap().waiting;
            let me: Member = mine.held().unwrap().entries.member(&mine.keys.id).unwrap();
            let sealed = Store::sealed_for(&sent, &me).unwrap();
            self.settles();
            mine.lead(1, mine.received(&sealed).unwrap()).unwrap();
            its.is_with_the_leader(&sent).unwrap();
            its.take(&mine.sealed().unwrap()).unwrap();
        }
        assert!(!self.settles().gave && !other.settles().gave, "it ends");
    }
}

#[test]
fn a_machine_that_joins_has_all_accounts_and_each_keeps_its_folder() {
    let (a, b) = (machine(), machine());
    a.add("work", &person("1"));
    a.chooses("work", "one");
    b.add("job", &person("1"));
    b.add("work", &person("2"));
    b.chooses("work", "two");
    std::fs::create_dir_all(b.of.path("home/one")).unwrap();
    let folders = (b.dir_of("job"), b.dir_of("work"));
    a.settles();
    a.lets_in(&b);
    a.agrees_with(&b);
    let beside = support::registry(&b.of.home).names();
    let beside = beside.iter().find(|name| *name != "work").unwrap().clone();
    assert!(beside.starts_with("work-"), "{beside}");
    let wanted = ["work 1".to_owned(), format!("{beside} 2")];
    assert_eq!((a.has(), b.has()), (wanted.to_vec(), wanted.to_vec()));
    // What had another name has its folder still, with what Claude Code keeps there.
    assert_eq!((b.dir_of("work"), b.dir_of(&beside)), folders);
    assert_eq!(b.chosen().active, "work", "the fleet's choice");
    let pins = |of: &Machine| of.chosen().pins;
    let both = [
        (b.folder("one"), "work".to_owned()),
        (b.folder("two"), beside.clone()),
    ];
    assert!(
        both.iter().all(|pin| pins(&b).contains(pin)),
        "{:?}",
        pins(&b)
    );
    // The other folder is not on the first machine yet.
    assert_eq!(pins(&a), [(a.folder("one"), "work".to_owned())]);
    assert!(a.settles().waits);
    std::fs::create_dir_all(a.of.path("home/two")).unwrap();
    assert!(!a.settles().waits);
    assert!(pins(&a).contains(&(a.folder("two"), beside)));
}

fn two() -> (Machine, Machine) {
    let (a, b) = (machine(), machine());
    a.add("work", &person("1"));
    a.add("play", &person("2"));
    a.settles();
    a.lets_in(&b);
    a.agrees_with(&b);
    assert_eq!(b.has(), ["play 2", "work 1"]);
    (a, b)
}

#[test]
fn a_change_on_one_machine_is_one_on_all_of_them() {
    let (a, b) = two();
    let folder = a.dir_of("work").unwrap();
    std::fs::write(folder.join("kept"), "here").unwrap();
    // Another name, given on the other machine.
    b.chooses("work", "one");
    b.asks("PATCH", "profiles/work", json!({ "to": "job" }));
    a.agrees_with(&b);
    assert_eq!(
        (a.has(), b.has()),
        (vec!["job 1".into(), "play 2".into()], a.has())
    );
    assert_eq!(a.dir_of("job").as_ref(), Some(&folder));
    assert!(folder.join("kept").exists());
    assert_eq!(
        (a.chosen().active, b.chosen().active),
        ("job".into(), "job".into())
    );

    // One without a folder: a server of the owner's.
    let server = json!({ "provider": "local", "server": { "url": "http://ml:8000", "network": "lan",
        "model": { "id": "m", "contextWindow": 1000, "tools": true }, "standIn": "T3" } });
    a.add("own", &server);
    a.agrees_with(&b);
    let last = |of: &Machine| of.has().iter().find(|one| one.starts_with("own")).cloned();
    assert_eq!(last(&b).as_deref(), Some("own http://ml:8000|m"));
    b.asks("DELETE", "profiles/own", json!({}));
    a.agrees_with(&b);
    assert_eq!(last(&a), None);

    // Removed here, and added again as another one.
    a.asks("DELETE", "profiles/job", json!({}));
    a.agrees_with(&b);
    assert_eq!((a.has(), b.has()), (vec!["play 2".into()], a.has()));
    b.add("job", &person("3"));
    a.agrees_with(&b);
    assert_eq!(
        (a.has(), b.has()),
        (vec!["job 3".into(), "play 2".into()], b.has())
    );

    // Removed here and edited there after it, before either heard of the other: the later counts.
    let label = |of: &Machine| {
        let registry = support::registry(&of.of.home);
        registry.get("play").unwrap().label.clone()
    };
    let mut edited = person("2");
    edited["label"] = json!("evenings");
    a.asks("DELETE", "profiles/play", json!({}));
    a.settles();
    std::thread::sleep(std::time::Duration::from_millis(5));
    b.add("play", &edited);
    a.agrees_with(&b);
    assert_eq!(
        (a.has(), b.has()),
        (vec!["job 3".into(), "play 2".into()], a.has())
    );
    let evenings = Some("evenings".to_owned());
    assert_eq!((label(&a), label(&b)), (evenings.clone(), evenings));
}

#[test]
fn a_file_that_is_damaged_or_lost_removes_nothing_from_the_fleet() {
    let (a, b) = two();
    let file = a.of.home.registry();
    let was = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{ \"version\": 2, \"prof").unwrap();
    let why = a.ctx(settle).unwrap_err();
    assert!(why.contains("is not read"), "{why}");
    let mut damaged: Value = serde_json::from_slice(&was).unwrap();
    damaged["profiles"]["work"] = json!("?");
    std::fs::write(&file, damaged.to_string()).unwrap();
    a.agrees_with(&b);
    assert_eq!(b.has(), ["play 2", "work 1"]);
    std::fs::remove_file(&file).unwrap();
    a.agrees_with(&b);
    assert_eq!(
        (a.has(), b.has()),
        (b.has(), vec!["play 2".into(), "work 1".into()])
    );
}

#[test]
fn what_the_fleet_brought_goes_when_the_machine_leaves_but_not_under_a_session() {
    let (a, b) = (machine(), machine());
    a.add("work", &person("1"));
    a.add("play", &person("2"));
    b.add("own", &person("3"));
    a.settles();
    a.lets_in(&b);
    a.agrees_with(&b);
    assert_eq!(b.has(), ["own 3", "play 2", "work 1"]);
    let session = session_on(&b.of, "work");
    b.store().leave(&b.of.home).unwrap();
    let settled = b.settles();
    assert_eq!(b.has(), ["own 3", "work 1"]);
    assert!(
        settled.hindered[0].contains("the fleet removed work"),
        "{settled:?}"
    );
    let entries = b.store().held().unwrap().entries;
    let names = |entries: &Entries| entries.accounts().into_keys().collect::<Vec<_>>();
    assert_eq!(
        names(&entries),
        ["own"],
        "its own goes on, the other is on its way out"
    );
    std::fs::remove_file(session).unwrap();
    b.settles();
    assert_eq!(b.has(), ["own 3"]);
    assert_eq!(a.has(), ["own 3", "play 2", "work 1"]);
}
