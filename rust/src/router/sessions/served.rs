//! What the router's ledger says of the sessions here: which account and model answered each last,
//! and what all its requests come to at list price. It is read once and from then on where it grew.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::Value;

use crate::model::paths::Home;
use crate::providers::ProviderId;
use crate::providers::keyed::{self, models};
use crate::router::ledger::{self, Follower};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// A model, and who gives it: two may give one by the same name at two prices.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Model {
    by: String,
    name: String,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Answered {
    /// Who answered last. The account that a session was started on is no more than where the router
    /// looks first.
    pub(super) account: Option<String>,
    model: Option<Model>,
    used: BTreeMap<Model, models::Used>,
}

/// What the requests of a session cost in dollars, at the list price of their models: a subscription
/// has paid for it where one answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub(super) struct Spent {
    pub(super) usd: f64,
    /// Some were answered by a model that has no list price here: it was more.
    pub(super) more: bool,
}

impl std::ops::AddAssign for Spent {
    fn add_assign(&mut self, other: Self) {
        self.usd += other.usd;
        self.more |= other.more;
    }
}

/// How far the ledger was read, and what it said by then.
#[derive(Default)]
struct Served {
    ledger: Follower,
    by: HashMap<String, Answered>,
}

static SERVED: LazyLock<Mutex<HashMap<PathBuf, Served>>> = LazyLock::new(Mutex::default);

fn read(home: &Home) -> MutexGuard<'static, HashMap<PathBuf, Served>> {
    let mut all = SERVED.lock().unwrap_or_else(PoisonError::into_inner);
    let Served { ledger, by } = all.entry(home.root().to_owned()).or_default();
    let since = crate::model::time::now_ms().unsigned_abs();
    let since = since.saturating_sub(ledger::DAYS_KEPT * DAY_MS);
    let is_of_a_session = |line: &str| line.contains("\"team\"");
    ledger.each(home.root(), since, is_of_a_session, |row| {
        if let Some(team) = ledger::team_of(row) {
            by.entry(team.to_owned()).or_default().take(row);
        }
    });
    all
}

/// By the sessions' ids.
pub(super) fn all(home: &Home) -> HashMap<String, Answered> {
    let all = read(home);
    let served = all.get(home.root());
    served.map(|served| served.by.clone()).unwrap_or_default()
}

/// The account that answered this session's last request.
pub(super) fn account(home: &Home, id: &str) -> Option<String> {
    let all = read(home);
    all.get(home.root())?.by.get(id)?.account.clone()
}

impl Answered {
    fn take(&mut self, row: &Value) {
        let word = |key: &str| row.get(key).and_then(Value::as_str);
        let model = Model {
            by: word("kind").unwrap_or_default().to_owned(),
            name: word("model").unwrap_or_default().to_owned(),
        };
        if let Some(used) = row.get("usage").filter(|used| used.is_object()) {
            *self.used.entry(model.clone()).or_default() += used_in(used);
        }
        let is_turn =
            row.get("status").and_then(Value::as_u64) == Some(200) && word("why").is_none();
        let account = match word("via") {
            Some(ledger::OWN_LOGIN) => word("session"),
            via => via,
        };
        if let (true, Some(account)) = (is_turn, account) {
            self.account = Some(account.to_owned());
            self.model = Some(model);
        }
    }

    /// `None` where it has asked for nothing yet.
    pub(super) fn spent(&self, home: &Home) -> Option<Spent> {
        let costs = self.used.iter().map(|(model, used)| {
            let usd = model.facts(home).cost(used);
            Spent {
                usd: usd.unwrap_or_default(),
                more: usd.is_none(),
            }
        });
        costs.reduce(|mut all, one| {
            all += one;
            all
        })
    }

    /// What its model takes in besides words, where that is known.
    pub(super) fn takes(&self, home: &Home) -> Option<Vec<models::Medium>> {
        self.model.as_ref()?.facts(home).takes
    }
}

fn used_in(usage: &Value) -> models::Used {
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or_default();
    let for_an_hour = count("cacheHour");
    models::Used {
        input: count("input"),
        cached: count("cacheRead"),
        written: count("cacheCreation").saturating_sub(for_an_hour),
        written_for_an_hour: for_an_hour,
        output: count("output"),
    }
}

impl Model {
    fn facts(&self, home: &Home) -> models::Facts {
        // Claude Code's own login is one of Anthropic's too.
        let by = match self.by.as_str() {
            "session" => ProviderId::Anthropic.as_str(),
            by => keyed::row(by).map_or(by, |row| row.catalogue_id()),
        };
        models::facts(home, by, &self.name)
    }
}
