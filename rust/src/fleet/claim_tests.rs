//! Five machines, one login, and a company that signs everybody out when a refresh token is used
//! twice. Whatever happens to the machines in whichever order, that must not happen.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::json;
use tokio::time::{Instant, sleep};

use super::*;
use crate::model::dice::Dice;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const LIFE: i64 = 8 * HOUR;
/// How often a machine looks at its login.
const LOOK: i64 = 5 * MINUTE;
const RUNS: u64 = 4_000;
const AT_ONCE: u64 = 8;

#[derive(Debug, Clone)]
struct Pc {
    disk: Login,
    /// What the disk held at some time before.
    copy: Login,
    /// It has internet.
    is_online: bool,
    /// Those with the same number reach each other.
    net: i64,
    is_off: bool,
    asleep_until: i64,
    /// How far its clock is off.
    skew: i64,
    /// Since when it is up and online without a break.
    steady_since: i64,
    /// Since when it has this login: another machine may hand it a later sign-in that has run out.
    has_since: i64,
    /// A disk that was put back, or a computer that was copied, may be the only one that has a login.
    is_member: bool,
}

struct Scene {
    seed: u64,
    dice: Dice,
    pcs: Vec<Pc>,
    files: BTreeMap<String, (Claim, i64)>,
    shelf: Login,
    /// By sign-in: how many tokens the company gave, of which it takes the last one.
    given: BTreeMap<i64, i64>,
    names: i64,
    /// The sign-ins whose last token nobody has: a machine ended, or was cut off, between the
    /// company's answer and telling anybody.
    lost: BTreeSet<i64>,
    /// What may happen besides falling asleep and slow answers.
    is_rough: bool,
    renewals: usize,
}

struct Game {
    start: Instant,
    scene: Mutex<Scene>,
}

#[derive(Clone)]
struct At {
    game: Arc<Game>,
    pc: usize,
    name: String,
}

fn first(sign_in: i64, now: i64, claim: &str) -> Login {
    Login {
        grant: json!([sign_in, 0]),
        until_ms: now + LIFE,
        from_ms: now,
        sign_in,
        renewed: 0,
        claim: Some(claim.to_owned()),
        came_by: None,
        ended: None,
    }
}

impl Pc {
    fn takes(&mut self, login: &Login, now: i64) {
        if self.disk != *login {
            self.disk = login.clone();
            self.has_since = now;
        }
    }

    fn sleeps(&mut self, until: i64) {
        self.asleep_until = self.asleep_until.max(until);
    }

    /// Up, awake and online for an hour.
    fn is_steady(&self, now: i64) -> bool {
        let since = self.steady_since.max(self.asleep_until).max(self.has_since);
        !self.is_off && self.is_online && now - since > HOUR
    }
}

impl Game {
    fn new(seed: u64) -> Arc<Self> {
        let first = first(1, 0, "f0");
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) + 1);
        let pcs = (0..5).map(|_| Pc {
            disk: first.clone(),
            copy: first.clone(),
            is_online: true,
            net: 0,
            is_off: false,
            asleep_until: 0,
            skew: dice.below(4 * MINUTE) - 2 * MINUTE,
            steady_since: 0,
            has_since: 0,
            is_member: true,
        });
        let pcs = pcs.collect();
        let scene = Scene {
            seed,
            pcs,
            files: BTreeMap::new(),
            shelf: first,
            given: [(1, 0)].into(),
            names: 1,
            lost: BTreeSet::new(),
            is_rough: !seed.is_multiple_of(3),
            renewals: 0,
            dice,
        };
        Arc::new(Self {
            start: Instant::now(),
            scene: Mutex::new(scene),
        })
    }

    fn time(&self) -> i64 {
        i64::try_from(self.start.elapsed().as_millis()).unwrap()
    }

    fn scene(&self) -> MutexGuard<'_, Scene> {
        self.scene.lock().unwrap()
    }
}

impl Scene {
    /// The token of a sign-in that is good now.
    fn good(&self, sign_in: i64) -> Value {
        json!([sign_in, self.given[&sign_in]])
    }

    /// Whether Google has it: whoever asks there finds it.
    fn is_known(&self, token: &Value) -> bool {
        let in_file = |(claim, _): &(Claim, i64)| match &claim.came {
            Came::Login { sealed, .. } => {
                serde_json::from_str::<Login>(sealed).unwrap().grant == *token
            }
            _ => false,
        };
        self.shelf.grant == *token || self.files.values().any(in_file)
    }

    /// Whether the login after this one's was sealed before it was let in, and nobody who can open
    /// it is there to seal it anew.
    fn is_shut_out(&self, pc: usize, now: i64) -> bool {
        let to = |(claim, _): &(Claim, i64)| match &claim.came {
            Came::Login { sealed, to } => {
                let login: Login = serde_json::from_str(sealed).unwrap();
                login.is_after(&self.pcs[pc].disk).then(|| to.clone())
            }
            _ => None,
        };
        let has_it = |n: &String| {
            let pc = &self.pcs[n.parse::<usize>().unwrap()];
            pc.is_member && pc.is_steady(now)
        };
        let is_shut = |to: Vec<String>| !to.contains(&pc.to_string()) && !to.iter().any(has_it);
        self.files.values().filter_map(to).any(is_shut)
    }

    fn told(&self) -> String {
        let pcs = self.pcs.iter();
        let pcs = pcs.map(|pc| format!("\n  {pc:?} {}", serde_json::to_string(&pc.disk).unwrap()));
        let pcs = pcs.collect::<Vec<_>>().concat();
        let of = self.files.iter();
        let open: Vec<_> = of.map(|(n, c)| format!("\n {n} {c:?}")).collect();
        format!(
            "seed {}, given {:?}, shelf has {:?}{pcs}\n  {}",
            self.seed,
            self.given,
            self.shelf,
            open.concat()
        )
    }

    fn sign_in(&mut self, pc: usize, now: i64) {
        self.names += 1;
        let next = format!("f{}", self.names);
        let sign_in = self.pcs[pc].disk.sign_in.max(now) + 1;
        self.given.insert(sign_in, 0);
        self.pcs[pc].disk = first(sign_in, now, &next);
    }

    /// Something befalls one of the machines. Every third run has no crash, no new sign-in and no
    /// disk that is put back.
    fn stir(&mut self, now: i64) {
        let pc = self.dice.one_of(5);
        let long = now + MINUTE + self.dice.below(30 * HOUR);
        match self.dice.below(if self.is_rough { 8 } else { 5 }) {
            0 => self.pcs[pc].sleeps(long),
            1 => self.pcs[pc].is_online = !self.pcs[pc].is_online,
            2 => self.pcs[pc].net = self.dice.below(3),
            3 => self.pcs.iter_mut().for_each(|pc| pc.net = 0),
            4 => self.pcs[pc].copy = self.pcs[pc].disk.clone(),
            5 => self.pcs[pc].is_off = !self.pcs[pc].is_off,
            _ => self.stir_roughly(pc, now),
        }
        self.pcs[pc].steady_since = now;
    }

    fn stir_roughly(&mut self, pc: usize, now: i64) {
        match self.dice.below(8) {
            // The disk is put back, or the computer was copied and the copy is switched on.
            0..=3 => {
                let copy = self.pcs[pc].copy.clone();
                self.pcs[pc].takes(&copy, now);
            }
            4 => self.sign_in(pc, now),
            _ if self.pcs[pc].is_member => self.pcs[pc].is_member = false,
            // Let in again, by one that gives it what it has, if that is later.
            _ => {
                let by = self.dice.one_of(5);
                let its = self.pcs[by].disk.clone();
                if its.is_after(&self.pcs[pc].disk) {
                    self.pcs[pc].takes(&its, now);
                }
                self.pcs[pc].is_member = true;
            }
        }
    }
}

impl At {
    /// Time passes: an answer takes a while, or the machine falls asleep in the middle.
    async fn passes(&self) {
        let (wait, sleeps) = {
            let mut scene = self.game.scene();
            let wait = match scene.dice.below(40) {
                0 => 90_000,
                1..=5 => 5_000,
                _ => 200,
            };
            let sleeps = scene.dice.once_in(60);
            (wait, sleeps.then(|| MINUTE + scene.dice.below(20 * HOUR)))
        };
        if let Some(long) = sleeps {
            let until = self.game.time() + long;
            self.game.scene().pcs[self.pc].sleeps(until);
        }
        sleep(Duration::from_millis(wait)).await;
        self.awake().await;
    }

    async fn awake(&self) {
        loop {
            let until = self.game.scene().pcs[self.pc].asleep_until;
            let left = until - self.game.time();
            if left <= 0 {
                return;
            }
            sleep(Duration::from_millis(left.cast_unsigned())).await;
        }
    }

    /// One call to Google: slow, unanswered though it was done, or not reached.
    async fn shelf<T>(&self, call: impl FnOnce(&mut Scene) -> T) -> Result<T, Away> {
        self.passes().await;
        let done = {
            let mut scene = self.game.scene();
            if !scene.pcs[self.pc].is_online {
                return Err(Away);
            }
            let done = call(&mut scene);
            (!scene.dice.once_in(50)).then_some(done)
        };
        self.passes().await;
        done.ok_or(Away)
    }

    fn has(&self) -> Login {
        self.game.scene().pcs[self.pc].disk.clone()
    }
}

impl Shelf for At {
    async fn look(&self) -> Result<Option<Login>, Away> {
        self.shelf(|scene| Some(scene.shelf.clone())).await
    }

    fn fresh(&self) -> impl Future<Output = Result<[String; 2], Away>> {
        let mut scene = self.game.scene();
        scene.names += 1;
        let names = [format!("f{}", scene.names), format!("a{}", scene.names)];
        std::future::ready(Ok(names))
    }

    async fn make(&self, name: &str, claim: &Claim) -> Result<bool, Away> {
        let at = self.game.time();
        let make = |scene: &mut Scene| {
            let is_new = !scene.files.contains_key(name);
            if is_new {
                scene.files.insert(name.to_owned(), (claim.clone(), at));
            }
            is_new
        };
        self.shelf(make).await
    }

    async fn read(&self, name: &str) -> Result<Option<Found>, Away> {
        let read = |scene: &mut Scene| scene.files.get(name).cloned();
        let found = self.shelf(read).await?;
        let now = self.game.time();
        Ok(found.map(|(claim, at)| Found {
            claim,
            age_ms: now - at,
        }))
    }

    async fn write(&self, name: &str, claim: &Claim) -> Result<(), Away> {
        for _ in 0..3 {
            let write = |scene: &mut Scene| {
                let made = scene.files[name].1;
                scene.files.insert(name.to_owned(), (claim.clone(), made));
            };
            if self.shelf(write).await.is_ok() {
                return Ok(());
            }
        }
        Err(Away)
    }
}

impl Machine for At {
    fn me(&self) -> &str {
        &self.name
    }

    fn now(&self) -> i64 {
        self.game.time() + self.game.scene().pcs[self.pc].skew
    }

    fn seal(&self, login: &Login) -> Option<Came> {
        let scene = self.game.scene();
        let members = scene.pcs.iter().enumerate().filter(|(_, pc)| pc.is_member);
        Some(Came::Login {
            sealed: serde_json::to_string(login).unwrap(),
            to: members.map(|(n, _)| n.to_string()).collect(),
        })
    }

    fn open(&self, sealed: &str) -> Option<Login> {
        let scene = self.game.scene();
        let file = scene
            .files
            .values()
            .find_map(|(claim, _)| match &claim.came {
                Came::Login { sealed: its, to } if its == sealed => Some(to.clone()),
                _ => None,
            });
        let is_for_me = file?.contains(&self.name);
        is_for_me.then(|| serde_json::from_str(sealed).unwrap())
    }

    fn is_short(&self, to: &[String]) -> bool {
        let scene = self.game.scene();
        let mut members = scene.pcs.iter().enumerate().filter(|(_, pc)| pc.is_member);
        members.any(|(n, _)| !to.contains(&n.to_string()))
    }

    async fn ask(&self, machine: &str) -> Option<Login> {
        self.passes().await;
        let scene = self.game.scene();
        let other = &scene.pcs[machine.parse::<usize>().unwrap()];
        let is_up = !other.is_off && other.asleep_until <= self.game.time();
        let is_near = other.net == scene.pcs[self.pc].net;
        (is_up && is_near).then(|| other.disk.clone())
    }

    fn keep(&self, login: &Login) -> impl Future<Output = ()> {
        let mut scene = self.game.scene();
        let pc = &mut scene.pcs[self.pc];
        if login.is_after(&pc.disk) || (login.ended.is_some() && !pc.disk.is_after(login)) {
            pc.takes(login, self.game.time());
        }
        std::future::ready(())
    }
}

impl Company for At {
    type Line = ();

    async fn reach(&self) -> Result<(), Away> {
        self.passes().await;
        let is_online = self.game.scene().pcs[self.pc].is_online;
        is_online.then_some(()).ok_or(Away)
    }

    async fn renew(&self, (): (), grant: &Value) -> Answer {
        let now = self.game.time();
        let answer = {
            let mut scene = self.game.scene();
            if !scene.pcs[self.pc].is_online {
                return Answer::Unclear;
            }
            let sign_in = grant[0].as_i64().unwrap();
            let good = scene.good(sign_in);
            if *grant == good {
                *scene.given.get_mut(&sign_in).unwrap() += 1;
                scene.renewals += 1;
                Answer::New {
                    grant: scene.good(sign_in),
                    from_ms: now,
                    until_ms: now + LIFE,
                }
            } else {
                // The old one, a second time. That is only bearable where the new one is lost.
                assert!(
                    !scene.is_known(&good),
                    "{} used a token twice: {}",
                    self.name,
                    scene.told()
                );
                let holds = |pc: &&Pc| pc.disk.grant == good && pc.is_steady(now);
                let held = scene.pcs.iter().find(holds);
                assert!(held.is_none(), "{held:?} has the login and told nobody");
                scene.lost.insert(sign_in);
                Answer::Refused("invalid_grant".to_owned())
            }
        };
        self.passes().await;
        // The answer may be lost on its way.
        let is_unheard = self.game.scene().is_rough && self.game.scene().dice.once_in(200);
        if is_unheard { Answer::Unclear } else { answer }
    }
}

/// What a machine does all day.
async fn lives(at: At) {
    loop {
        at.awake().await;
        sleep(Duration::from_millis(LOOK.cast_unsigned())).await;
        at.awake().await;
        if at.game.scene().pcs[at.pc].is_off {
            continue;
        }
        let is_leader = at.told();
        if is_leader {
            at.uploads().await;
        }
        let _ = file(&at, &at.has()).await;
        let held = at.has();
        let due = if is_leader { 50 } else { 25 };
        if held.ended.is_none() && share_left(&held, at.now()) < due {
            renew(&at, &held).await;
        }
    }
}

impl At {
    /// The machines that reach each other have the same; the first of them leads.
    fn told(&self) -> bool {
        let now = self.game.time();
        let mut scene = self.game.scene();
        let net = scene.pcs[self.pc].net;
        let is_near = |pc: &Pc| pc.net == net && !pc.is_off && pc.asleep_until <= now;
        let all: Vec<usize> = (0..5).filter(|n| is_near(&scene.pcs[*n])).collect();
        let after = |one: Login, pc: &usize| {
            let its = &scene.pcs[*pc].disk;
            if its.is_after(&one) { its.clone() } else { one }
        };
        let newest = all.iter().fold(scene.pcs[self.pc].disk.clone(), after);
        for pc in &all {
            scene.pcs[*pc].takes(&newest, now);
        }
        all.first() == Some(&self.pc)
    }

    /// The leader keeps the store at Google.
    async fn uploads(&self) {
        let Ok(Some(there)) = self.look().await else {
            return;
        };
        self.keep(&there).await;
        let mine = self.has();
        let put = |scene: &mut Scene| {
            if mine.is_after(&scene.shelf) {
                scene.shelf = mine.clone();
            }
        };
        let _ = self.shelf(put).await;
    }
}

/// A machine that is up and online for a while has a token that is good.
fn is_served(game: &Game) {
    let now = game.time();
    let scene = game.scene();
    // Given, and not heard yet, or never: this only shows at the next renewal.
    let is_lost = |sign_in: i64| {
        let good = scene.good(sign_in);
        let has = |pc: &Pc| pc.disk.grant == good || pc.copy.grant == good;
        !scene.is_known(&good) && !scene.pcs.iter().any(has)
    };
    for (n, pc) in scene.pcs.iter().enumerate() {
        let sign_in = pc.disk.sign_in;
        let is_lost = scene.lost.contains(&sign_in) || is_lost(sign_in);
        let is_good = pc.disk.until_ms > now && pc.disk.ended.is_none();
        let is_away = !pc.is_member || !pc.is_steady(now) || scene.is_shut_out(n, now);
        let is_served = is_lost || is_good || is_away;
        assert!(
            is_served,
            "{n} has no good token at {now}: {}",
            scene.told()
        );
    }
}

async fn played(seed: u64) -> (usize, usize) {
    let game = Game::new(seed);
    let at = |pc: usize| At {
        game: Arc::clone(&game),
        pc,
        name: pc.to_string(),
    };
    let mut machines: Vec<_> = (0..5).map(|pc| Box::pin(lives(at(pc)))).collect();
    while game.time() < 48 * HOUR {
        let wait = 10 * MINUTE + game.scene().dice.below(3 * HOUR);
        let until = Instant::now() + Duration::from_millis(wait.cast_unsigned());
        while Instant::now() < until {
            let next = until.min(Instant::now() + Duration::from_millis(LOOK.cast_unsigned()));
            let _ =
                tokio::time::timeout_at(next, futures_util::future::join_all(machines.iter_mut()))
                    .await;
            is_served(&game);
        }
        let now = game.time();
        game.scene().stir(now);
        if game.scene().is_rough && game.scene().dice.once_in(3) {
            // One ends in the middle of whatever it does, and is started again.
            let pc = game.scene().dice.one_of(5);
            machines[pc] = Box::pin(lives(at(pc)));
        }
    }
    let scene = game.scene();
    (scene.renewals, scene.lost.len())
}

/// Renewals and lost logins of the runs that begin at `first`.
fn all_played(first: u64) -> [usize; 2] {
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    let runtime = runtime.enable_time().start_paused(true).build().unwrap();
    let mut count = [0; 2];
    for seed in (first..RUNS).filter(|seed| seed % AT_ONCE == first) {
        let (renewals, lost) = runtime.block_on(played(seed));
        count[0] += renewals;
        count[1] += lost;
    }
    count
}

#[test]
fn no_refresh_token_is_used_by_two_machines_whatever_happens_to_them() {
    let [renewals, lost] = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..AT_ONCE)
            .map(|first| scope.spawn(move || all_played(first)))
            .collect();
        let counts = runs.into_iter().map(|run| run.join().unwrap());
        counts.fold([0; 2], |all, one| [all[0] + one[0], all[1] + one[1]])
    });
    assert!(renewals > 4_000, "{renewals}");
    // Lost is what a machine had when it ended, or fell asleep for hours, before it told anybody.
    // That happens here at every sixtieth step.
    assert!(lost * 25 < renewals, "{lost} of {renewals} were lost");
}
