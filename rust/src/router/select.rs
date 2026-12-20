//! Which concrete targets a request may go to, in order (Node's
//! router/select.js, port spec 2.3 and 2.4): the class's route from the table,
//! each entry expanded (a session target, a pinned or best Anthropic account,
//! the alternates: local servers that answer the class, then GLM per Z.ai
//! profile), anything penalised or already tried removed, and the
//! conversation's previous target moved to the front when it is still there.

use std::collections::HashMap;

use crate::model::registry::CLASS_ORDER;
use crate::model::route_table::{AnthropicMode, RouteTable, Target};
use crate::router::affinity::Bound;

/// Where a request can go, resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// The session's own login, as the client sent it.
    Session { name: String },
    /// A profile's login, read by zclaude.
    Anthropic {
        name: String,
        profile: String,
        model: Option<String>,
    },
    /// A Z.ai profile with a model selector (`latest`, `latest:fast`).
    Zai {
        name: String,
        profile: Option<String>,
        model: String,
    },
    /// A local server.
    Endpoint {
        name: String,
        url: String,
        model: String,
        context_window: Option<u64>,
        tools: bool,
    },
}

impl Resolved {
    /// The name penalties, exclusions and affinity use: the profile for an account, else the target's.
    #[must_use]
    pub fn key(&self) -> &str {
        match self {
            Self::Anthropic { profile, .. } => profile,
            Self::Session { name } | Self::Zai { name, .. } | Self::Endpoint { name, .. } => name,
        }
    }

    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Session { .. } => "session",
            Self::Anthropic { .. } => "anthropic",
            Self::Zai { .. } => "zai",
            Self::Endpoint { .. } => "endpoint",
        }
    }
}

/// A local server from the registry, as the alternates need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalServer {
    pub name: String,
    pub url: String,
    pub model: String,
    pub context_window: Option<u64>,
    pub tools: bool,
    /// The Claude class it stands in for; it answers that class and every one below.
    pub equivalent: String,
}

/// One Anthropic account from the inventory, in the snapshot's account order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    /// The classes it can take now (eligibility by usage and plan).
    pub eligible: Vec<String>,
}

/// What the selector knows of the machine, refreshed every 30 s by its owner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The accounts and the classes each can take now.
    pub accounts: Vec<Account>,
    /// Per class, the accounts with room, best first (Node's `rank`); absent: `accounts` order.
    pub ranked: HashMap<String, Vec<String>>,
    /// Z.ai profiles in registry order.
    pub zai: Vec<String>,
    pub local: Vec<LocalServer>,
    /// Per class, each ranked account's deadline (wall-clock ms): the latest moment its
    /// perishable room can start being spent. An account without one is a reserve.
    pub deadlines: HashMap<String, HashMap<String, u64>>,
    /// The next moment time alone changes the ranking (a window's reset, a refresh token's expiry).
    pub next_event_ms: Option<u64>,
    /// The live view the CLI, the console and the extension show: per class the ranked
    /// accounts with their deadlines, and every account's windows (`api/state`, `api/events`).
    pub standing: serde_json::Value,
}

/// What selection needs to know about the request.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    pub klass: &'a str,
    pub session_profile: Option<&'a str>,
    pub needs_tools: bool,
    /// Prompt tokens an endpoint would be sent (Node's estimate: adapted body bytes / 3.7).
    pub prompt_tokens: u64,
    pub max_tokens: u64,
}

#[derive(Debug, Clone)]
struct Penalty {
    until_ms: u64,
    why: String,
}

/// Targets sitting out: account-wide (by name) or for one class (name + class).
#[derive(Debug, Default)]
pub struct Penalties {
    held: HashMap<String, Penalty>,
}

fn scoped(name: &str, klass: &str) -> String {
    format!("{name}\0{klass}")
}

impl Penalties {
    /// Node's `penalise`: a class-scoped penalty lasts `for_ms`, else until the
    /// class window's reset, else 30 min; an account-wide one lasts `for_ms`
    /// (none at all when that is unknown).
    pub fn penalise(
        &mut self,
        name: &str,
        for_ms: Option<u64>,
        why: &str,
        now_ms: u64,
        klass: Option<&str>,
        class_reset_ms: Option<u64>,
    ) {
        if name.is_empty() {
            return;
        }
        let (key, length) = match klass {
            Some(klass) => (
                scoped(name, klass),
                for_ms.or(class_reset_ms).unwrap_or(1_800_000),
            ),
            None => (name.to_owned(), for_ms.unwrap_or(0)),
        };
        self.held.insert(
            key,
            Penalty {
                until_ms: now_ms + length,
                why: why.to_owned(),
            },
        );
    }

    /// Whether the target sits out now: account-wide, or for this class.
    pub fn penalised(&mut self, name: &str, now_ms: u64, klass: Option<&str>) -> bool {
        let mut live = |key: &str| match self.held.get(key) {
            Some(p) if p.until_ms > now_ms => true,
            Some(_) => {
                self.held.remove(key);
                false
            }
            None => false,
        };
        live(name) || klass.is_some_and(|k| live(&scoped(name, k)))
    }

    /// Who sits out now: (name, class or none, until, why), for the page.
    #[must_use]
    pub fn sitting_out(&self, now_ms: u64) -> Vec<(String, Option<String>, u64, String)> {
        self.held
            .iter()
            .filter(|(_, p)| p.until_ms > now_ms)
            .map(|(key, p)| {
                let (name, klass) = key.split_once('\0').map_or((key.clone(), None), |(n, k)| {
                    (n.to_owned(), Some(k.to_owned()))
                });
                (name, klass, p.until_ms, p.why.clone())
            })
            .collect()
    }

    /// When the next penalty ends (a moment the choice changes at).
    #[must_use]
    pub fn next_end(&self, now_ms: u64) -> Option<u64> {
        self.held
            .values()
            .map(|p| p.until_ms)
            .filter(|until| *until > now_ms)
            .min()
    }

    /// Why a target sits out, for the router's status.
    #[must_use]
    pub fn why(&self, name: &str) -> Option<&str> {
        self.held.get(name).map(|p| p.why.as_str())
    }
}

/// Node's `answersClass`: a server answers its class and every class below it.
#[must_use]
pub fn answers_class(equivalent: &str, klass: &str) -> bool {
    let own = CLASS_ORDER.iter().position(|c| *c == equivalent);
    let asked = CLASS_ORDER.iter().position(|c| *c == klass);
    matches!((own, asked), (Some(own), Some(asked)) if asked <= own)
}

/// Why an endpoint cannot take a request, or `None` (Node's `endpointRefusal`).
fn endpoint_refusal(server: &LocalServer, ask: &Ask<'_>) -> Option<String> {
    if ask.needs_tools && !server.tools {
        return Some("the request needs tools the server does not have".into());
    }
    if let Some(window) = server.context_window.filter(|w| *w > 0) {
        let needed = ask.prompt_tokens + ask.max_tokens;
        if needed > window {
            return Some(format!(
                "about {needed} tokens, past its {window}-token context"
            ));
        }
    }
    None
}

/// The selector's per-pick state.
/// A conversation moves off its account only for one whose room must start being spent in
/// under `1/MOVE_MARGIN` of the time its own must (owner, 20 Dec 2026: urgency decides at every
/// turn, even while the current account has room).
pub const MOVE_MARGIN: f64 = 1.5;
/// ... and only after it has sat this long where its cache lives: a move re-pays the cached context.
pub const MIN_DWELL_MS: u64 = 600_000;

pub struct Picker<'a> {
    pub table: &'a RouteTable,
    pub snapshot: &'a Snapshot,
    pub penalties: &'a mut Penalties,
    pub now_ms: u64,
}

impl Picker<'_> {
    /// The class's route: its targets from the table (Node's `candidatesFor`).
    #[must_use]
    pub fn candidates(&self, klass: &str) -> Vec<(String, Target)> {
        let route = self.table.route(klass);
        let route = if route.is_empty() {
            self.table.route("unknown")
        } else {
            route
        };
        route
            .iter()
            .filter_map(|name| self.table.target(name).map(|t| (name.clone(), t.clone())))
            .collect()
    }

    fn own_has_room(&mut self, ask: &Ask<'_>) -> bool {
        let Some(own) = ask.session_profile else {
            return true;
        };
        if self.penalties.penalised(own, self.now_ms, Some(ask.klass)) {
            return false;
        }
        self.snapshot
            .accounts
            .iter()
            .find(|a| a.name == own)
            .is_none_or(|a| a.eligible.iter().any(|c| c == ask.klass))
    }

    /// Whether a conversation on account `from` should move to `to`, the class's first:
    /// `to`'s room lapses sooner by the margin, and a conversation whose cache lives on
    /// `from` (`dwell_ms`) has been there long enough.
    #[allow(clippy::cast_precision_loss)] // ms spans far below 2^52
    fn urgent_elsewhere(&self, klass: &str, from: &str, to: &str, dwell_ms: Option<u64>) -> bool {
        if from == to || dwell_ms.is_some_and(|d| d < MIN_DWELL_MS) {
            return false;
        }
        let deadlines = self.snapshot.deadlines.get(klass);
        let slack = |name: &str| {
            deadlines
                .and_then(|d| d.get(name))
                .map(|at| at.saturating_sub(self.now_ms) as f64)
        };
        match (slack(to), slack(from)) {
            (Some(_), None) => true,
            (Some(to), Some(from)) => to * MOVE_MARGIN < from,
            (None, _) => false,
        }
    }

    /// The account a resolved target spends: a profile, or the session's own login.
    fn account_of<'r>(target: &'r Resolved, ask: &Ask<'r>) -> Option<&'r str> {
        match target {
            Resolved::Anthropic { profile, .. } => Some(profile),
            Resolved::Session { .. } => ask.session_profile,
            Resolved::Zai { .. } | Resolved::Endpoint { .. } => None,
        }
    }

    /// The accounts with room for the class, best first, not sitting out or tried.
    fn ranked(
        &mut self,
        ask: &Ask<'_>,
        excluded: &[String],
        model: Option<&String>,
    ) -> Vec<Resolved> {
        let order: Vec<String> = match self.snapshot.ranked.get(ask.klass) {
            Some(ranked) => ranked.clone(),
            None => self
                .snapshot
                .accounts
                .iter()
                .filter(|a| a.eligible.iter().any(|c| c == ask.klass))
                .map(|a| a.name.clone())
                .collect(),
        };
        let mut out = Vec::new();
        for name in order {
            if excluded.contains(&name)
                || self
                    .penalties
                    .penalised(&name, self.now_ms, Some(ask.klass))
            {
                continue;
            }
            out.push(Resolved::Anthropic {
                name: "any".into(),
                profile: name,
                model: model.cloned(),
            });
        }
        out
    }

    /// One table entry, expanded (Node's `expand`).
    fn expand(
        &mut self,
        name: &str,
        target: &Target,
        ask: &Ask<'_>,
        excluded: &[String],
        mode: AnthropicMode,
        dwell_ms: Option<u64>,
    ) -> Vec<Resolved> {
        let sits_out = |this: &mut Self, key: &str| {
            this.penalties.penalised(key, this.now_ms, None) || excluded.iter().any(|e| e == key)
        };
        match target {
            Target::Session => {
                if mode == AnthropicMode::Balanced || !self.own_has_room(ask) {
                    return self.ranked(ask, excluded, None);
                }
                // Its own login only while no other account's room lapses much sooner.
                if let Some(own) = ask.session_profile {
                    let ranked = self.ranked(ask, excluded, None);
                    if ranked.first().is_some_and(|first| {
                        self.urgent_elsewhere(ask.klass, own, first.key(), dwell_ms)
                    }) {
                        return ranked;
                    }
                }
                if sits_out(self, name) {
                    Vec::new()
                } else {
                    vec![Resolved::Session {
                        name: name.to_owned(),
                    }]
                }
            }
            Target::Alternates => self.alternates(ask, excluded),
            Target::Zai { zai_profile, model } => {
                if sits_out(self, name) {
                    Vec::new()
                } else {
                    vec![Resolved::Zai {
                        name: name.to_owned(),
                        profile: zai_profile.clone(),
                        model: model.clone(),
                    }]
                }
            }
            Target::Anthropic { profile, model, .. } if profile == "auto" => {
                self.ranked(ask, excluded, model.as_ref())
            }
            Target::Anthropic { profile, model, .. } => {
                // A pinned profile is used even when full; only penalties and tries remove it.
                if self
                    .penalties
                    .penalised(profile, self.now_ms, Some(ask.klass))
                    || excluded.contains(profile)
                {
                    Vec::new()
                } else {
                    vec![Resolved::Anthropic {
                        name: name.to_owned(),
                        profile: profile.clone(),
                        model: model.clone(),
                    }]
                }
            }
        }
    }

    /// Local servers that answer the class (closest class first), then GLM per Z.ai profile.
    fn alternates(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved> {
        let mut servers: Vec<&LocalServer> = self
            .snapshot
            .local
            .iter()
            .filter(|s| answers_class(&s.equivalent, ask.klass))
            .collect();
        servers.sort_by_key(|s| CLASS_ORDER.iter().position(|c| *c == s.equivalent));
        let mut out = Vec::new();
        for server in servers {
            if self.penalties.penalised(&server.name, self.now_ms, None)
                || excluded.contains(&server.name)
            {
                continue;
            }
            if let Some(why) = endpoint_refusal(server, ask) {
                tracing::debug!(server = %server.name, %why, "an endpoint cannot take this request");
                continue;
            }
            out.push(Resolved::Endpoint {
                name: server.name.clone(),
                url: server.url.clone(),
                model: server.model.clone(),
                context_window: server.context_window,
                tools: server.tools,
            });
        }
        for profile in &self.snapshot.zai {
            let name = format!("glm.{profile}");
            if self.penalties.penalised(&name, self.now_ms, None) || excluded.contains(&name) {
                continue;
            }
            let model = if ask.klass == "haiku" {
                "latest:fast"
            } else {
                "latest"
            };
            out.push(Resolved::Zai {
                name,
                profile: Some(profile.clone()),
                model: model.into(),
            });
        }
        out
    }

    /// Every target the request may go to, in order; `prefer` (the
    /// conversation's last target) moves to the front when it is still there.
    pub fn choose(
        &mut self,
        ask: &Ask<'_>,
        excluded: &[String],
        prefer: Option<&Bound>,
    ) -> Vec<Resolved> {
        let mode = self.table.anthropic;
        let dwell_ms = prefer.map(|b| self.now_ms.saturating_sub(b.since_ms));
        let mut out = Vec::new();
        for (name, target) in self.candidates(ask.klass) {
            out.extend(self.expand(&name, &target, ask, excluded, mode, dwell_ms));
        }
        if let Some(prefer) = prefer
            && let Some(at) = out
                .iter()
                .position(|t| t.key() == prefer.target)
                .filter(|at| *at > 0)
        {
            // The cache's home goes first unless another account's room is lapsing much sooner.
            let leave = out.first().zip(out.get(at)).is_some_and(|(first, held)| {
                Self::account_of(first, ask)
                    .zip(Self::account_of(held, ask))
                    .is_some_and(|(to, from)| self.urgent_elsewhere(ask.klass, from, to, dwell_ms))
            });
            if !leave {
                let chosen = out.remove(at);
                out.insert(0, chosen);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(anthropic: AnthropicMode) -> RouteTable {
        RouteTable {
            anthropic,
            ..RouteTable::default()
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            accounts: vec![
                Account {
                    name: "roomy".into(),
                    eligible: vec!["opus".into(), "sonnet".into(), "haiku".into()],
                },
                Account {
                    name: "spent".into(),
                    eligible: vec![],
                },
                Account {
                    name: "gramini".into(),
                    eligible: vec!["sonnet".into(), "haiku".into()],
                },
            ],
            ranked: HashMap::new(),
            zai: vec!["chinese".into()],
            local: vec![
                LocalServer {
                    name: "big".into(),
                    url: "http://b".into(),
                    model: "q-big".into(),
                    context_window: Some(131_072),
                    tools: true,
                    equivalent: "sonnet".into(),
                },
                LocalServer {
                    name: "small".into(),
                    url: "http://s".into(),
                    model: "q-small".into(),
                    context_window: Some(8_000),
                    tools: false,
                    equivalent: "haiku".into(),
                },
            ],
            ..Snapshot::default()
        }
    }

    fn ask(klass: &str) -> Ask<'_> {
        Ask {
            klass,
            session_profile: Some("gramini"),
            needs_tools: false,
            prompt_tokens: 1_000,
            max_tokens: 1_000,
        }
    }

    fn bound(target: &str) -> Bound {
        Bound {
            target: target.into(),
            since_ms: 0,
        }
    }

    fn keys(targets: &[Resolved]) -> Vec<String> {
        targets
            .iter()
            .map(|t| format!("{}:{}", t.kind(), t.key()))
            .collect()
    }

    #[test]
    fn follows_the_default_routes_in_sticky_mode() {
        let (t, s, mut p) = (
            table(AnthropicMode::Sticky),
            snapshot(),
            Penalties::default(),
        );
        let mut picker = Picker {
            table: &t,
            snapshot: &s,
            penalties: &mut p,
            now_ms: 1,
        };
        assert_eq!(
            keys(&picker.choose(&ask("sonnet"), &[], None)),
            ["endpoint:big", "zai:glm.chinese", "session:session"],
            "sonnet: the sonnet-class server (not the haiku one), then GLM, then the session"
        );
        let haiku = picker.choose(&ask("haiku"), &[], None);
        assert_eq!(
            keys(&haiku),
            [
                "endpoint:small",
                "endpoint:big",
                "zai:glm.chinese",
                "session:session"
            ],
            "closest class first"
        );
        assert_eq!(
            haiku[2],
            Resolved::Zai {
                name: "glm.chinese".into(),
                profile: Some("chinese".into()),
                model: "latest:fast".into()
            }
        );
        let own = Ask {
            session_profile: Some("roomy"),
            ..ask("opus")
        };
        assert_eq!(
            keys(&picker.choose(&own, &[], None)),
            ["session:session"],
            "the main agent stays on its own login while it has room"
        );
        assert_eq!(
            keys(&picker.choose(&ask("opus"), &[], None)),
            ["anthropic:roomy"],
            "gramini has no opus room: rotated"
        );
    }

    /// A Pro account whose window lapses in an hour, ranked before an Ultra whose deadline is `ultra_in`.
    fn lapsing(now: u64, ultra_in: Option<u64>) -> Snapshot {
        let opus = || vec!["opus".to_owned()];
        let mut of_class = HashMap::from([("pro".to_owned(), now + 3_600_000)]);
        if let Some(later) = ultra_in {
            of_class.insert("ultra".into(), now + later);
        }
        Snapshot {
            accounts: vec![
                Account {
                    name: "pro".into(),
                    eligible: opus(),
                },
                Account {
                    name: "ultra".into(),
                    eligible: opus(),
                },
            ],
            ranked: HashMap::from([(
                "opus".to_owned(),
                vec!["pro".to_owned(), "ultra".to_owned()],
            )]),
            deadlines: HashMap::from([("opus".to_owned(), of_class)]),
            ..Snapshot::default()
        }
    }

    #[test]
    fn a_conversation_leaves_its_account_for_lapsing_room_after_it_has_settled() {
        let now = 10_000_000_000;
        let mut p = Penalties::default();
        let balanced = table(AnthropicMode::Balanced);
        let on_ultra = |since_ms| Bound {
            target: "ultra".into(),
            since_ms,
        };
        let first = |snapshot: &Snapshot, p: &mut Penalties, bound: &Bound| {
            let mut picker = Picker {
                table: &balanced,
                snapshot,
                penalties: p,
                now_ms: now,
            };
            keys(&picker.choose(&ask("opus"), &[], Some(bound)))[0].clone()
        };
        let reserve = lapsing(now, None);
        assert_eq!(
            first(&reserve, &mut p, &on_ultra(now - 300_000)),
            "anthropic:ultra",
            "five minutes in: the cache stays where it is"
        );
        assert_eq!(
            first(&reserve, &mut p, &on_ultra(now - MIN_DWELL_MS)),
            "anthropic:pro",
            "settled, and Pro's room lapses within the hour while Ultra's waits: it moves"
        );
        let close = lapsing(now, Some(5_000_000));
        assert_eq!(
            first(&close, &mut p, &on_ultra(0)),
            "anthropic:ultra",
            "an hour against 83 minutes is inside the margin: no move"
        );
        let far = lapsing(now, Some(5_500_000));
        assert_eq!(
            first(&far, &mut p, &on_ultra(0)),
            "anthropic:pro",
            "an hour against 92 minutes is past it"
        );
    }

    #[test]
    fn sticky_mode_keeps_its_own_login_only_while_no_room_lapses_much_sooner() {
        let now = 10_000_000_000;
        let mut p = Penalties::default();
        let sticky = table(AnthropicMode::Sticky);
        let own = Ask {
            session_profile: Some("ultra"),
            ..ask("opus")
        };
        let reserve = lapsing(now, None);
        let mut picker = Picker {
            table: &sticky,
            snapshot: &reserve,
            penalties: &mut p,
            now_ms: now,
        };
        assert_eq!(
            keys(&picker.choose(&own, &[], None))[0],
            "anthropic:pro",
            "a new conversation spends the lapsing Pro window, not its own Ultra"
        );
        let settled_here = Bound {
            target: "session".into(),
            since_ms: now - 60_000,
        };
        assert_eq!(
            keys(&picker.choose(&own, &[], Some(&settled_here))),
            ["session:session"],
            "a conversation a minute into its cache stays"
        );
        let mut ultra_first = lapsing(now, Some(600_000));
        ultra_first
            .ranked
            .insert("opus".into(), vec!["ultra".into(), "pro".into()]);
        let mut picker = Picker {
            table: &sticky,
            snapshot: &ultra_first,
            penalties: &mut p,
            now_ms: now,
        };
        assert_eq!(
            keys(&picker.choose(&own, &[], None)),
            ["session:session"],
            "its own account ranks first: its own login"
        );
    }

    #[test]
    fn rotates_a_spent_session_and_spreads_in_balanced_mode() {
        let (t, s, mut p) = (
            table(AnthropicMode::Sticky),
            snapshot(),
            Penalties::default(),
        );
        let mut picker = Picker {
            table: &t,
            snapshot: &s,
            penalties: &mut p,
            now_ms: 1,
        };
        let opus = Ask {
            session_profile: Some("spent"),
            ..ask("opus")
        };
        assert_eq!(
            keys(&picker.choose(&opus, &[], None)),
            ["anthropic:roomy"],
            "a full own account rotates to the one with room"
        );
        let balanced = table(AnthropicMode::Balanced);
        let mut picker = Picker {
            table: &balanced,
            snapshot: &s,
            penalties: &mut p,
            now_ms: 1,
        };
        assert_eq!(
            keys(&picker.choose(&ask("sonnet"), &["roomy".into()], None))
                .last()
                .unwrap(),
            "anthropic:gramini"
        );
    }

    #[test]
    fn refuses_endpoints_that_lack_tools_or_room_and_skips_what_sits_out() {
        let (t, s, mut p) = (
            table(AnthropicMode::Sticky),
            snapshot(),
            Penalties::default(),
        );
        p.penalise("glm.chinese", Some(60_000), "unreachable", 1, None, None);
        let mut picker = Picker {
            table: &t,
            snapshot: &s,
            penalties: &mut p,
            now_ms: 1,
        };
        let tools = Ask {
            needs_tools: true,
            ..ask("haiku")
        };
        assert_eq!(
            keys(&picker.choose(&tools, &[], None)),
            ["endpoint:big", "session:session"],
            "small has no tools; GLM sits out"
        );
        let long = Ask {
            prompt_tokens: 7_500,
            ..ask("haiku")
        };
        assert_eq!(
            keys(&picker.choose(&long, &["big".into()], None)),
            ["session:session"],
            "past small's context; big tried"
        );
    }

    #[test]
    fn penalises_account_wide_or_per_class_as_node_does() {
        let mut p = Penalties::default();
        p.penalise("roomy", None, "no length", 100, None, None);
        assert!(
            !p.penalised("roomy", 100, None),
            "an account penalty of unknown length is none"
        );
        p.penalise("roomy", None, "fable spent", 100, Some("fable"), None);
        assert!(p.penalised("roomy", 101, Some("fable")));
        assert!(
            !p.penalised("roomy", 101, Some("opus")),
            "other classes still served"
        );
        assert!(
            p.penalised("roomy", 100 + 1_799_999, Some("fable")),
            "30 min when the reset is unknown"
        );
        assert!(!p.penalised("roomy", 100 + 1_800_000, Some("fable")));
        p.penalise(
            "roomy",
            None,
            "class reset known",
            0,
            Some("opus"),
            Some(5_000),
        );
        assert!(
            p.penalised("roomy", 4_999, Some("opus")) && !p.penalised("roomy", 5_000, Some("opus"))
        );
        p.penalise("roomy", Some(10), "quota", 0, None, None);
        assert!(
            p.penalised("roomy", 5, Some("haiku")),
            "account-wide covers every class"
        );
    }

    #[test]
    fn moves_the_conversations_target_to_the_front_when_still_allowed() {
        let (t, s, mut p) = (
            table(AnthropicMode::Sticky),
            snapshot(),
            Penalties::default(),
        );
        let mut picker = Picker {
            table: &t,
            snapshot: &s,
            penalties: &mut p,
            now_ms: 1,
        };
        assert_eq!(
            keys(&picker.choose(&ask("haiku"), &[], Some(&bound("glm.chinese"))))[0],
            "zai:glm.chinese"
        );
        assert_eq!(
            keys(&picker.choose(&ask("haiku"), &[], Some(&bound("gone"))))[0],
            "endpoint:small",
            "absent: no change"
        );
        assert!(
            answers_class("sonnet", "haiku")
                && !answers_class("haiku", "sonnet")
                && !answers_class("opus", "unknown")
        );
    }
}
