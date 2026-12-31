use serde_json::json;
use tempfile::TempDir;

use super::*;

struct Machine {
    dir: TempDir,
    store: Store,
}

fn machine() -> Machine {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::of(&Home::at(dir.path())).unwrap();
    Machine { dir, store }
}

impl Machine {
    fn member(&self) -> Member {
        Member::first(&self.store.keys, "desk".to_owned(), 1)
    }

    fn says(&self, name: &str) -> Option<String> {
        self.store.held().unwrap().entries.get(&Kind::Var.of(name))
    }

    fn set(&self, name: &str, value: Option<&str>) {
        let change = (Kind::Var.of(name), value.map(|value| json!(value)));
        assert!(self.store.change(|_| vec![change]).unwrap());
    }

    /// Let `new` in, as the leader.
    fn lets_in(&self, new: &Self, term: u64) {
        let fleet = self.store.held().unwrap().head.fleet;
        let member = new.member().let_in_by(&self.store.keys, &fleet).unwrap();
        let key = Kind::Member.of(member.id().unwrap());
        let change = (key, serde_json::to_value(member).ok());
        self.store.change(|_| vec![change]).unwrap();
        self.store.lead(term, Entries::default()).unwrap();
        let sealed = self.store.sealed().unwrap();
        let bring = |old: &Entries, _: &Entries| {
            let vars = old.0.iter().filter(|(key, _)| key.kind == Kind::Var);
            Entries(vars.map(|(k, e)| (k.clone(), e.clone())).collect())
        };
        new.store
            .join(&sealed, &self.store.keys.line, bring)
            .unwrap();
    }

    /// What this machine changed goes to the leader, which sends the new version back.
    fn tells(&self, leader: &Self, term: u64) {
        let sent = self.store.held().unwrap().waiting;
        let sealed = Store::sealed_for(&sent, &leader.member()).unwrap();
        let changed = leader.store.received(&sealed).unwrap();
        let made = leader.store.lead(term, changed).unwrap();
        let sent = Sent {
            entries: sent,
            made,
        };
        let theirs = leader.store.sealed().unwrap();
        self.store.take_after(&theirs, &sent).unwrap();
    }
}

#[test]
fn what_the_leader_has_waits_here_until_its_version_is_here() {
    let (leader, other) = (machine(), machine());
    leader.lets_in(&other, 1);
    other.tells(&leader, 1);
    let before = leader.store.sealed().unwrap();
    other.set("TOKEN", Some("new"));
    let entries = other.store.held().unwrap().waiting;
    let made = leader.store.lead(1, entries.clone()).unwrap();
    let sent = Sent { entries, made };
    other.store.has_after_all(&sent).unwrap();
    other.store.take_after(&before, &sent).unwrap();
    assert_eq!(other.says("TOKEN").as_deref(), Some("new"));
    assert!(!other.store.held().unwrap().waiting.0.is_empty());
    let after = leader.store.sealed().unwrap();
    other.store.take_after(&after, &sent).unwrap();
    assert_eq!(other.says("TOKEN").as_deref(), Some("new"));
    assert!(other.store.held().unwrap().waiting.0.is_empty());
}

#[test]
fn a_machine_alone_has_a_store_and_what_it_changes_counts_at_once() {
    let one = machine();
    one.set("TOKEN", Some("a"));
    assert_eq!(one.says("TOKEN").as_deref(), Some("a"));
    let head = one.store.lead(1, Entries::default()).unwrap();
    assert!(one.store.held().unwrap().waiting.0.is_empty());
    assert_eq!(
        one.store.lead(1, Entries::default()).unwrap(),
        head,
        "nothing changed"
    );
    one.set("TOKEN", None);
    assert_eq!(one.says("TOKEN"), None);
}

#[test]
fn a_change_reaches_the_leader_and_from_it_the_others() {
    let (lead, one, two) = (machine(), machine(), machine());
    one.set("BROUGHT", Some("along"));
    lead.lets_in(&one, 1);
    one.tells(&lead, 1);
    assert_eq!(lead.says("BROUGHT").as_deref(), Some("along"));
    lead.lets_in(&two, 1);
    one.store.take(&lead.store.sealed().unwrap()).unwrap();
    two.set("TOKEN", Some("b"));
    two.tells(&lead, 1);
    assert!(one.store.take(&lead.store.sealed().unwrap()).unwrap());
    assert!(
        !one.store.take(&lead.store.sealed().unwrap()).unwrap(),
        "no newer"
    );
    for machine in [&lead, &one, &two] {
        assert_eq!(machine.says("TOKEN").as_deref(), Some("b"));
        assert!(machine.store.held().unwrap().waiting.0.is_empty());
    }
}

#[test]
fn two_halves_that_led_themselves_lose_nothing_when_they_meet() {
    let (one, two) = (machine(), machine());
    one.lets_in(&two, 1);
    one.set("ONE", Some("1"));
    one.store.lead(1, Entries::default()).unwrap();
    two.set("TWO", Some("2"));
    two.store.lead(2, Entries::default()).unwrap();
    // The second one steps down, though its version is the higher one.
    two.store.take(&one.store.sealed().unwrap()).unwrap();
    assert_eq!(two.says("TWO").as_deref(), Some("2"));
    two.tells(&one, 1);
    for machine in [&one, &two] {
        assert_eq!(machine.says("ONE").as_deref(), Some("1"));
        assert_eq!(machine.says("TWO").as_deref(), Some("2"));
    }
}

#[test]
fn a_store_is_taken_only_from_a_machine_that_somebody_let_in() {
    let (lead, one, two) = (machine(), machine(), machine());
    lead.lets_in(&one, 1);
    lead.lets_in(&two, 1);
    // The first one has not heard of the second, which leads now.
    two.set("NEW", Some("leader"));
    two.store.lead(2, Entries::default()).unwrap();
    let good = two.store.sealed().unwrap();
    let refused = |bent: &Sealed| one.store.take(bent).is_err();

    let mut bent = good.clone();
    bent.head.version += 1;
    assert!(refused(&bent), "the signature is of another head");
    let mut bent = good.clone();
    bent.file[300] ^= 1;
    assert!(refused(&bent), "another file");
    let stranger = machine();
    let held = two.store.held().unwrap();
    let forged = seal(&stranger.store.keys, held.head.clone(), &held.entries).unwrap();
    assert!(refused(&forged), "nobody let it in");
    let mut with_itself = held.entries.clone();
    let id = stranger.store.keys.id.clone();
    let member = serde_json::to_value(stranger.member()).ok();
    with_itself.put(Kind::Member.of(id), member, "", 1);
    let forged = seal(&stranger.store.keys, held.head, &with_itself).unwrap();
    assert!(refused(&forged), "it only says so itself");
    assert!(one.store.take(&good).unwrap());

    // Taken out: neither what it signs nor whom it lets in counts any more.
    let out = (Kind::Gone.of(&*two.store.keys.id), Some(json!({})));
    lead.store.change(|_| vec![out]).unwrap();
    lead.store.lead(3, Entries::default()).unwrap();
    one.store.take(&lead.store.sealed().unwrap()).unwrap();
    two.set("STILL", Some("here"));
    two.store.lead(9, Entries::default()).unwrap();
    assert!(refused(&two.store.sealed().unwrap()));
    assert!(
        two.store.take(&lead.store.sealed().unwrap()).is_err(),
        "nor can it read on"
    );
}

#[test]
fn a_program_that_ends_while_it_writes_leaves_a_whole_store() {
    let one = machine();
    let at = one.dir.path().join("fleet");
    let names = [STORE, SIGNED, NEXT].map(|name| at.join(name));
    let read = || names.clone().map(|name| fs::read(name).unwrap());
    let before = read();
    one.set("TOKEN", Some("a"));
    one.store.lead(1, Entries::default()).unwrap();
    let after = read();
    // The order of writing: the next head, the store, the head.
    for written in 0..=3 {
        let order = [2, 0, 1];
        for (at, name) in order.into_iter().enumerate() {
            let from = if at < written { &after } else { &before };
            fs::write(&names[name], &from[name]).unwrap();
        }
        let version = one.store.sealed().unwrap().head.version;
        assert_eq!(version, u64::from(written >= 2), "{written} of 3 written");
    }
}

/// Two hundred entries as a fleet of ten machines with five accounts has them.
fn full(machine: &Machine) {
    let grant = json!({ "accessToken": "a".repeat(110), "refreshToken": "r".repeat(110), "scope": "s".repeat(120) });
    let login = json!({ "grant": grant, "until_ms": 9, "from_ms": 5, "sign_in": 1, "renewed": 2 });
    let logins = (0..20).map(|n| (Kind::Login.of(format!("l{n}")), Some(login.clone())));
    let note = json!("Ask before you use the graphics card; at night it is free for anybody.");
    let notes = (0..170).map(|n| (Kind::Note.of(format!("n{n}")), Some(note.clone())));
    let all: Vec<_> = logins.chain(notes).collect();
    assert!(machine.store.change(|_| all).unwrap());
}

#[test]
fn a_store_with_two_hundred_entries_stays_small() {
    let machine = machine();
    full(&machine);
    let bytes = machine.store.sealed().unwrap().file.len();
    assert!(bytes < 200_000, "{bytes}");
}

#[test]
#[ignore = "speed: run with --release -- --ignored"]
fn a_store_is_changed_in_under_50_ms() {
    let machine = machine();
    full(&machine);
    let begun = std::time::Instant::now();
    machine.set("GH_TOKEN", Some("invented"));
    let took = begun.elapsed();
    crate::model::cli::out(&format!("changed and sealed in {took:?}"));
    assert!(took.as_millis() < 50, "{took:?}");
}
