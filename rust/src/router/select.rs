//! Which concrete targets a request may go to, in order (Node's
//! router/select.js, port spec 2.3 and 2.4): the tier's route from the table,
//! each entry expanded (a session target, a pinned or best Anthropic account,
//! the alternates: local servers that answer the tier, then GLM per Z.ai
//! profile), anything penalised or already tried removed, and the
//! conversation's previous target moved to the front when it is still there.

use std::collections::HashMap;

use crate::model::roles::{Mode, Role, Settings};
use crate::model::route_table::{AnthropicMode, RouteTable, Target};
use crate::model::tiers::Tier;
use crate::providers::body::Body;
use crate::providers::{Billing, ProviderId, driver};

/// Where a request can go, resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// The session's own login, as the client sent it.
    Session { name: String },
    /// An account of a provider: an Anthropic profile (read by cdeck), a Z.ai profile with a
    /// model selector (`latest`, `latest:fast`), or a local server.
    Account {
        /// The table entry's name, or the server's.
        name: String,
        provider: ProviderId,
        /// The profile whose login is spent: always set for Anthropic, none for a Z.ai target
        /// that takes the first profile that is not locked, none for a local server.
        profile: Option<String>,
        /// A pinned model, a selector, or a server's model (none: the request's own).
        model: Option<String>,
        /// Where a local server is.
        endpoint: Option<String>,
    },
    /// A harness login that runs the request's whole task in its own agent loop (`agy`
    /// over ACP): the router does not forward the request, it hands over the subagent's task.
    Harness {
        /// The table-style name: `agy.<login>`.
        name: String,
        /// The login's profile (an entry of `harness/logins.json`).
        login: String,
    },
}

impl Resolved {
    /// The name penalties, exclusions and affinity use: the profile for an Anthropic account,
    /// else the target's.
    #[must_use]
    pub fn key(&self) -> &str {
        match self {
            Self::Account {
                provider: ProviderId::Anthropic,
                profile: Some(profile),
                ..
            } => profile,
            Self::Session { name } | Self::Account { name, .. } | Self::Harness { name, .. } => {
                name
            }
        }
    }

    /// The account it spends, as the person names it: a profile, or a local server.
    #[must_use]
    pub fn owner(&self) -> Option<&str> {
        match self {
            Self::Account {
                provider: ProviderId::Local,
                name,
                ..
            } => Some(name),
            Self::Account { profile, .. } => profile.as_deref(),
            Self::Harness { login, .. } => Some(login),
            Self::Session { .. } => None,
        }
    }

    /// What the ledger calls the target's kind.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Session { .. } => "session",
            Self::Harness { .. } => "harness",
            Self::Account {
                provider: ProviderId::Local,
                ..
            } => "endpoint",
            Self::Account { provider, .. } => provider.as_str(),
        }
    }

    /// An account of Anthropic (as opposed to a provider that stands in for it).
    #[must_use]
    pub const fn is_anthropic(&self) -> bool {
        matches!(
            self,
            Self::Session { .. }
                | Self::Account {
                    provider: ProviderId::Anthropic,
                    ..
                }
        )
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
    /// The tier it serves (its declared stand-in, held to one above its model's table tier,
    /// `Tiers::serving`): it answers that tier and every weaker one.
    pub serves: Tier,
}

/// One account from the inventory, in the snapshot's account order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub provider: ProviderId,
    /// The tiers it can take now (eligibility by usage and plan).
    pub eligible: Vec<Tier>,
}

/// An account that serves models and nothing more (Google, or a row of the provider table), as
/// selection needs it: what it is paid by, and the models it lists.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelAccount {
    pub name: String,
    pub provider: ProviderId,
    /// What the ledger files its calls under and its counted windows read them by: accounts that
    /// share their limits (keys of one Google project) share it.
    pub identity: String,
    pub billing: Billing,
    /// Its models, the one to take first in front (cheapest first), each with its tier where the
    /// table knows it.
    pub models: Vec<(String, Option<Tier>)>,
}

impl ModelAccount {
    /// The model for a request of `tier`: the first whose tier serves it.
    #[must_use]
    pub fn model_for(&self, tier: Tier) -> Option<&str> {
        self.models
            .iter()
            .find(|(_, own)| own.is_some_and(|own| own.serves(tier)))
            .map(|(id, _)| id.as_str())
    }

    /// The model for a session that was started on this account: the one it names, else one
    /// that serves the tier, else its strongest known one, else whatever it lists first.
    fn chosen(&self, wanted: Option<&str>, tier: Tier) -> Option<&str> {
        let ids = || self.models.iter().map(|(id, _)| id.as_str());
        let strongest = || {
            self.models
                .iter()
                .filter_map(|(id, own)| Some((id.as_str(), (*own)?)))
                .min_by_key(|(_, own)| *own)
                .map(|(id, _)| id)
        };
        ids()
            .find(|id| wanted == Some(*id))
            .or_else(|| self.model_for(tier))
            .or_else(strongest)
            .or_else(|| ids().next())
    }

    /// The name penalties, exclusions and affinity use.
    #[must_use]
    pub fn key(&self) -> String {
        format!("{}.{}", self.provider, self.name)
    }
}

/// What the selector knows of the machine, refreshed every 30 s by its owner.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// The accounts and the tiers each can take now.
    pub accounts: Vec<Account>,
    /// Per tier, the accounts of every provider with room, best first (`rank::rank`); absent:
    /// `accounts` order.
    pub ranked: HashMap<Tier, Vec<String>>,
    /// Z.ai profiles in registry order, those not locked.
    pub zai: Vec<String>,
    /// The accounts that serve models and nothing more, those not locked, in registry order. A
    /// subscription among them is an alternate; Google takes a session's research only.
    pub models: Vec<ModelAccount>,
    /// Harness logins (`harness/logins.json`) with room in their usage windows, in file order.
    /// They take research subagents' whole tasks only.
    pub harness: Vec<String>,
    /// Profiles locked by hand (any kind): never a target, whether ranked or pinned.
    pub locked: Vec<String>,
    pub local: Vec<LocalServer>,
    /// Per tier, each ranked account's deadline (wall-clock ms): the latest moment its
    /// perishable room can start being spent. An account without one is a reserve.
    pub deadlines: HashMap<Tier, HashMap<String, u64>>,
    /// The next moment time alone changes the ranking (a window's reset, a refresh token's expiry).
    pub next_event_ms: Option<u64>,
    /// The live view the CLI, the console and the extension show: per tier the ranked
    /// accounts with their deadlines, and every account's windows (`api/state`, `api/events`).
    pub standing: serde_json::Value,
    /// The profiles' roles and the routing mode.
    pub roles: RoleView,
}

impl Snapshot {
    /// The accounts of every provider that can take `tier` now, best first: the ranking when
    /// it has one, else the accounts in order.
    fn ranked_names(&self, tier: Tier) -> Vec<String> {
        match self.ranked.get(&tier) {
            Some(ranked) => ranked.clone(),
            None => self
                .accounts
                .iter()
                .filter(|a| a.eligible.contains(&tier))
                .map(|a| a.name.clone())
                .collect(),
        }
    }

    /// The Anthropic accounts that can take `tier` now, best first: the ranking of every
    /// provider's accounts narrowed to the logins an Anthropic target spends. An account the
    /// snapshot does not list is read as Anthropic.
    #[must_use]
    pub fn ranked_anthropic(&self, tier: Tier) -> Vec<String> {
        self.ranked_names(tier)
            .into_iter()
            .filter(|name| {
                self.accounts
                    .iter()
                    .find(|a| a.name == *name)
                    .is_none_or(|a| a.provider == ProviderId::Anthropic)
            })
            .collect()
    }
}

/// Roles as selection needs them: each profile's assigned roles, the mode, and roles.json.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoleView {
    /// Assigned roles by profile; an unassigned profile is absent.
    pub of: HashMap<String, Vec<Role>>,
    /// roles.json: the mode, the subagent map, the masters' tie-break order.
    pub settings: Settings,
    /// The tier table's tier for each role (`roles` of `tiers.json`); a role it leaves out works
    /// at [`Role::default_tier`].
    pub tiers: HashMap<Role, Tier>,
}

impl RoleView {
    /// Whether any profile holds a role. Without one, routing is exactly as before roles.
    #[must_use]
    pub fn in_use(&self) -> bool {
        !self.of.is_empty()
    }

    #[must_use]
    pub fn mode(&self) -> Mode {
        self.settings.mode
    }

    fn assigned(&self, name: &str) -> Option<&[Role]> {
        self.of
            .get(name)
            .map(Vec::as_slice)
            .filter(|r| !r.is_empty())
    }

    /// The tier a role works at: `roles.json`, else the tier table, else the role's default.
    #[must_use]
    pub fn tier_of(&self, role: Role) -> Tier {
        self.settings
            .tiers
            .iter()
            .find(|(r, _)| *r == role)
            .map(|(_, t)| *t)
            .or_else(|| self.tiers.get(&role).copied())
            .unwrap_or_else(|| role.default_tier())
    }

    /// An Anthropic account that may do a main session's work: a master or an extreme profile,
    /// or unassigned (master-equivalent, as before roles).
    #[must_use]
    pub fn main_capable(&self, name: &str) -> bool {
        self.assigned(name)
            .is_none_or(|roles| roles.iter().any(|r| r.runs_sessions()))
    }

    /// Whether a profile holds the extreme role, the only one T1 work (the user picked fable)
    /// goes to besides the session's own login.
    #[must_use]
    pub fn extreme(&self, name: &str) -> bool {
        self.assigned(name)
            .is_some_and(|roles| roles.contains(&Role::Extreme))
    }

    /// A Z.ai or local profile taking work that is not a subagent's role: one made a master,
    /// or an unassigned one where the route table sends it, in load-balancing mode only
    /// (failover mode has no alternates).
    fn helper_for_main(&self, name: Option<&str>) -> bool {
        match name.and_then(|n| self.assigned(n)) {
            Some(roles) => roles.iter().any(|r| r.runs_sessions()),
            None => self.mode() == Mode::Balance,
        }
    }

    /// Holds `role` itself (a master or extreme profile holding it too counts as a master: it
    /// comes last).
    #[must_use]
    pub fn holds(&self, name: &str, role: Role) -> bool {
        self.assigned(name)
            .is_some_and(|roles| roles.contains(&role) && !roles.iter().any(|r| r.runs_sessions()))
    }
}

/// What selection needs to know about the request.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    pub tier: Tier,
    pub session_profile: Option<&'a str>,
    /// From our own harness: an Anthropic plan's login does not serve it.
    pub native: bool,
    /// The model the request names.
    pub wanted: Option<&'a str>,
    pub needs_tools: bool,
    /// Prompt tokens an endpoint would be sent (Node's estimate: adapted body bytes / 3.7).
    pub prompt_tokens: u64,
    pub max_tokens: u64,
    /// A subagent conversation's role (attributed from the main agent's Agent call); `None`
    /// for the main agent and its helpers.
    pub role: Option<Role>,
    /// The parsed request, shared with the drivers and the ledger: Google's data rule reads
    /// it to see whether the request carries repository content.
    pub body: Option<&'a Body>,
}

#[derive(Debug, Clone)]
struct Penalty {
    until_ms: u64,
    why: String,
}

/// Targets sitting out: account-wide (by name) or for one tier (name + tier).
#[derive(Debug, Clone, Default)]
pub struct Penalties {
    held: HashMap<String, Penalty>,
    /// Things already said once (a skipped profile is logged once per session, not per pick).
    noted: std::collections::HashSet<String>,
}

fn scoped(name: &str, tier: Tier) -> String {
    format!("{name}\0{tier}")
}

impl Penalties {
    /// Node's `penalise`: a tier-scoped penalty lasts `for_ms`, else until the
    /// tier window's reset, else 30 min; an account-wide one lasts `for_ms`
    /// (none at all when that is unknown).
    pub fn penalise(
        &mut self,
        name: &str,
        for_ms: Option<u64>,
        why: &str,
        now_ms: u64,
        tier: Option<Tier>,
        tier_reset_ms: Option<u64>,
    ) {
        if name.is_empty() {
            return;
        }
        let (key, length) = match tier {
            Some(tier) => (
                scoped(name, tier),
                for_ms.or(tier_reset_ms).unwrap_or(1_800_000),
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

    /// Whether the target sits out now: account-wide, or for this tier.
    pub fn penalised(&mut self, name: &str, now_ms: u64, tier: Option<Tier>) -> bool {
        let mut live = |key: &str| match self.held.get(key) {
            Some(p) if p.until_ms > now_ms => true,
            Some(_) => {
                self.held.remove(key);
                false
            }
            None => false,
        };
        live(name) || tier.is_some_and(|t| live(&scoped(name, t)))
    }

    /// Whether `what` is being noted for the first time; later asks answer `false`.
    pub fn first_note(&mut self, what: &str) -> bool {
        self.noted.insert(what.to_owned())
    }

    /// Who sits out now: (name, tier or none, until, why), for the page.
    #[must_use]
    pub fn sitting_out(&self, now_ms: u64) -> Vec<(String, Option<Tier>, u64, String)> {
        self.held
            .iter()
            .filter(|(_, p)| p.until_ms > now_ms)
            .map(|(key, p)| {
                let (name, tier) = key
                    .split_once('\0')
                    .map_or((key.clone(), None), |(n, t)| (n.to_owned(), Tier::parse(t)));
                (name, tier, p.until_ms, p.why.clone())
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
/// A conversation moves off the account holding its prompt cache only when urgent: for one whose
/// room must start being spent in under `1/MOVE_MARGIN` of the time its own must (owner, 20 Dec
/// 2026: urgency decides at every turn, even while the current account has room). Short of that
/// it stays where its cache is, since a move re-pays the whole cached context (owner, 21 Dec:
/// caching is the last priority, "it should not switch until there is urgency").
pub const MOVE_MARGIN: f64 = 1.5;

pub struct Picker<'a> {
    pub table: &'a RouteTable,
    pub snapshot: &'a Snapshot,
    pub penalties: &'a mut Penalties,
    pub now_ms: u64,
}

impl Picker<'_> {
    /// The tier's route: its targets from the table (Node's `candidatesFor`).
    #[must_use]
    pub fn candidates(&self, tier: Tier) -> Vec<(String, Target)> {
        self.table
            .route(tier)
            .iter()
            .filter_map(|name| self.table.target(name).map(|t| (name.clone(), t.clone())))
            .collect()
    }

    fn own_has_room(&mut self, ask: &Ask<'_>) -> bool {
        let Some(own) = ask.session_profile else {
            return true;
        };
        if !self.snapshot.roles.main_capable(own)
            || self.penalties.penalised(own, self.now_ms, Some(ask.tier))
        {
            return false;
        }
        self.snapshot
            .accounts
            .iter()
            .find(|a| a.name == own)
            .is_none_or(|a| a.eligible.contains(&ask.tier))
    }

    /// Whether a conversation on account `from` must move to `to`, the tier's first: `to`'s
    /// room lapses sooner by the margin (an account with nothing running always yields to one
    /// whose room is lapsing).
    #[allow(clippy::cast_precision_loss)] // ms spans far below 2^52
    fn urgent_elsewhere(&self, tier: Tier, from: &str, to: &str) -> bool {
        if from == to {
            return false;
        }
        let deadlines = self.snapshot.deadlines.get(&tier);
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
            Resolved::Account {
                provider: ProviderId::Anthropic,
                profile,
                ..
            } => profile.as_deref(),
            Resolved::Session { .. } => ask.session_profile,
            Resolved::Account { .. } | Resolved::Harness { .. } => None,
        }
    }

    /// The Anthropic accounts with room for the tier, best first, not sitting out or tried.
    /// A T1 request is offered only to extreme profiles: a ranked account that is not one is
    /// never a place for it.
    fn ranked(
        &mut self,
        ask: &Ask<'_>,
        excluded: &[String],
        model: Option<&String>,
    ) -> Vec<Resolved> {
        let mut out = Vec::new();
        for name in self.snapshot.ranked_anthropic(ask.tier) {
            let roles = &self.snapshot.roles;
            if !roles.main_capable(&name)
                || (ask.tier == Tier::T1 && !roles.extreme(&name))
                || excluded.contains(&name)
                || self.penalties.penalised(&name, self.now_ms, Some(ask.tier))
            {
                continue;
            }
            out.push(Resolved::Account {
                name: "any".into(),
                provider: ProviderId::Anthropic,
                profile: Some(name),
                model: model.cloned(),
                endpoint: None,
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
    ) -> Vec<Resolved> {
        let sits_out = |this: &mut Self, key: &str| {
            this.penalties.penalised(key, this.now_ms, None) || excluded.iter().any(|e| e == key)
        };
        match target {
            Target::Session => {
                // A T1 request stays on the user's own login even where the main agent is spread.
                let spread = mode == AnthropicMode::Balanced && ask.tier != Tier::T1;
                if spread || !self.own_has_room(ask) {
                    return self.ranked(ask, excluded, None);
                }
                // Its own login only while no other account's room lapses much sooner.
                if let Some(own) = ask.session_profile {
                    let ranked = self.ranked(ask, excluded, None);
                    if ranked
                        .first()
                        .is_some_and(|first| self.urgent_elsewhere(ask.tier, own, first.key()))
                    {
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
                let locked = zai_profile
                    .as_ref()
                    .is_some_and(|p| self.snapshot.locked.contains(p));
                if locked || sits_out(self, name) {
                    Vec::new()
                } else {
                    vec![Resolved::Account {
                        name: name.to_owned(),
                        provider: ProviderId::Zai,
                        profile: zai_profile.clone(),
                        model: Some(model.clone()),
                        endpoint: None,
                    }]
                }
            }
            Target::Anthropic { profile, model, .. } if profile == "auto" => {
                self.ranked(ask, excluded, model.as_ref())
            }
            Target::Anthropic { profile, model, .. } => {
                // A pinned profile is used even when full; only a lock, penalties and tries remove it.
                if self.snapshot.locked.contains(profile)
                    || self
                        .penalties
                        .penalised(profile, self.now_ms, Some(ask.tier))
                    || excluded.contains(profile)
                {
                    Vec::new()
                } else {
                    vec![Resolved::Account {
                        name: name.to_owned(),
                        provider: ProviderId::Anthropic,
                        profile: Some(profile.clone()),
                        model: model.clone(),
                        endpoint: None,
                    }]
                }
            }
        }
    }

    /// Who stands in for Claude in a session of Claude Code: the owner's servers, GLM, and the
    /// other subscriptions. An account paid by the token is only used where it was chosen.
    fn alternates(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved> {
        let mut out = self.helpers(ask, excluded);
        out.extend(self.model_targets(ask, excluded, |_, account| {
            account.provider != ProviderId::Google
                && matches!(account.billing, Billing::Subscription { .. })
        }));
        out
    }

    /// Local servers that answer the tier (the weakest that does first), then GLM per Z.ai profile.
    /// A server that a session of our own was started on serves it with what it has.
    fn helpers(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved> {
        let mut servers: Vec<&LocalServer> = self
            .snapshot
            .local
            .iter()
            .filter(|s| {
                let is_own = ask.native && ask.session_profile == Some(&*s.name);
                is_own || s.serves.serves(ask.tier)
            })
            .collect();
        servers.sort_by_key(|s| std::cmp::Reverse(s.serves));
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
            out.push(Resolved::Account {
                name: server.name.clone(),
                provider: ProviderId::Local,
                profile: None,
                model: Some(server.model.clone()),
                endpoint: Some(server.url.clone()),
            });
        }
        for profile in &self.snapshot.zai {
            let name = format!("glm.{profile}");
            if self.penalties.penalised(&name, self.now_ms, None) || excluded.contains(&name) {
                continue;
            }
            let model = if ask.tier >= Tier::T4 {
                "latest:fast"
            } else {
                "latest"
            };
            out.push(Resolved::Account {
                name,
                provider: ProviderId::Zai,
                profile: Some(profile.clone()),
                model: Some(model.into()),
                endpoint: None,
            });
        }
        out
    }

    /// The role that places a request of our own harness: that of a session which another one has
    /// started, in load-balancing mode, once roles are given out. T1 work has its own rule.
    fn placed_by(&self, ask: &Ask<'_>) -> Option<Role> {
        let roles = &self.snapshot.roles;
        ask.role
            .filter(|_| roles.in_use() && roles.mode() == Mode::Balance && ask.tier != Tier::T1)
    }

    /// Whether `role`'s work goes to this target before any other. An account that is paid by the
    /// token is spent only where the session was started on it.
    fn is_for_role(&self, target: &Resolved, role: Role) -> bool {
        let holds = |name: &str| self.snapshot.roles.holds(name, role);
        target.owner().is_some_and(holds) && !self.paid_by_the_token(target)
    }

    /// Who may answer our own harness: whoever holds the role that places the request, then the
    /// profile the session was started on, then whoever served this conversation last, then the
    /// rest. Once roles are given out, a profile that runs no sessions takes its role's work only.
    /// A plan's login that only its maker's own program may use is not among them.
    fn for_native(
        &mut self,
        ask: &Ask<'_>,
        excluded: &[String],
        prefer: Option<&str>,
    ) -> Vec<Resolved> {
        let mut out = self.helpers(ask, excluded);
        out.extend(self.model_targets(ask, excluded, |_, _| true));
        let role = self.placed_by(ask);
        let is_placed = |target: &Resolved| role.is_some_and(|r| self.is_for_role(target, r));
        let is_chosen = |target: &Resolved| {
            ask.session_profile.is_some() && target.owner() == ask.session_profile
        };
        if self.snapshot.roles.in_use() {
            out.retain(|t| is_chosen(t) || is_placed(t) || self.main_ok(t, ask));
        }
        out.sort_by_key(|target| {
            let is_kept = prefer == Some(target.key());
            (!is_placed(target), !is_chosen(target), !is_kept)
        });
        out
    }

    /// The plan that serves a request of our own harness through its maker's program: the best of
    /// those that hold the role which places it, the one the session was started on, or, where
    /// nobody else can take the request without being paid by the token for it, the best one.
    pub fn plan_for_native(
        &mut self,
        ask: &Ask<'_>,
        is_left: bool,
        prefer: Option<&str>,
    ) -> Option<String> {
        if let Some(role) = self.placed_by(ask) {
            let holders: Vec<Resolved> = self
                .for_native(ask, &[], None)
                .into_iter()
                .filter(|target| self.is_for_role(target, role))
                .collect();
            let is_kept = holders.iter().any(|target| prefer == Some(target.key()));
            let plan = self.plan_of_role(role, ask);
            // As for a subagent of Claude Code: room that is running comes first, and a plan with
            // nothing running after the accounts that lose nothing by being used. A conversation
            // stays where its cache is.
            let lapses = plan.as_deref().is_some_and(|name| {
                let deadlines = self.snapshot.deadlines.get(&ask.tier);
                deadlines.is_some_and(|d| d.contains_key(name))
            });
            if plan.is_some() && (is_left || holders.is_empty() || (lapses && !is_kept)) {
                return plan;
            }
            if !holders.is_empty() && !is_left {
                return None;
            }
        }
        let plans = self.ranked(ask, &[], None);
        let mut names = plans.iter().filter_map(Resolved::owner);
        let chosen = names
            .clone()
            .find(|name| ask.session_profile == Some(*name));
        let is_left = is_left
            || !self.for_native(ask, &[], None).iter().any(|target| {
                target.owner() == ask.session_profile || !self.paid_by_the_token(target)
            });
        let name = chosen.or_else(|| names.next().filter(|_| is_left));
        name.map(str::to_owned)
    }

    /// The best plan with room for the request that holds `role`.
    fn plan_of_role(&mut self, role: Role, ask: &Ask<'_>) -> Option<String> {
        let names = self.snapshot.ranked_anthropic(ask.tier);
        names.into_iter().find(|name| {
            self.snapshot.roles.holds(name, role)
                && !self.penalties.penalised(name, self.now_ms, Some(ask.tier))
        })
    }

    /// Harness logins with room that may take a research subagent's whole task, in file order.
    fn harness_targets(&mut self, excluded: &[String]) -> Vec<Resolved> {
        let mut out = Vec::new();
        for login in &self.snapshot.harness {
            let name = format!("agy.{login}");
            if excluded.contains(&name)
                || self.snapshot.locked.contains(login)
                || self.penalties.penalised(&name, self.now_ms, None)
            {
                continue;
            }
            out.push(Resolved::Harness {
                name,
                login: login.clone(),
            });
        }
        out
    }

    fn paid_by_the_token(&self, target: &Resolved) -> bool {
        self.snapshot.models.iter().any(|account| {
            target.owner() == Some(account.name.as_str())
                && matches!(account.billing, Billing::Metered { .. })
        })
    }

    /// The model accounts `allow` lets take this request, in ranking order: with room at the
    /// tier, a model whose tier serves it, and nothing that the data rule keeps from it
    /// ([`Self::may_read`]). The account a session of our own was started on
    /// comes first and serves it with what it has.
    fn model_targets(
        &mut self,
        ask: &Ask<'_>,
        excluded: &[String],
        allow: impl Fn(&RoleView, &ModelAccount) -> bool,
    ) -> Vec<Resolved> {
        let snapshot = self.snapshot;
        let own = ask.session_profile.filter(|own| {
            ask.native
                && snapshot
                    .accounts
                    .iter()
                    .any(|a| a.name == *own && !a.eligible.is_empty())
        });
        let mut names: Vec<String> = own.map(str::to_owned).into_iter().collect();
        for name in snapshot.ranked_names(ask.tier) {
            if Some(name.as_str()) != own {
                names.push(name);
            }
        }
        let mut out = Vec::new();
        for name in names {
            let Some(account) = snapshot.models.iter().find(|a| a.name == name) else {
                continue;
            };
            let key = account.key();
            if excluded.contains(&key)
                || snapshot.locked.contains(&name)
                || !allow(&snapshot.roles, account)
                || self.penalties.penalised(&key, self.now_ms, Some(ask.tier))
            {
                continue;
            }
            let model = if own == Some(name.as_str()) {
                account.chosen(ask.wanted, ask.tier)
            } else {
                account.model_for(ask.tier)
            };
            let Some(model) = model else {
                continue;
            };
            if !self.may_read(ask, account, own == Some(name.as_str())) {
                continue;
            }
            out.push(Resolved::Account {
                name: key,
                provider: account.provider,
                profile: Some(name),
                model: Some(model.to_owned()),
                endpoint: None,
            });
        }
        out
    }

    /// The data rule: a company that learns from what an account is sent is sent no repository
    /// content, a skip logged once a session. A request of our own harness always has some: the
    /// project's instructions. `is_own`: the session was started on this account.
    fn may_read(&mut self, ask: &Ask<'_>, account: &ModelAccount, is_own: bool) -> bool {
        if driver(account.provider).takes_code(&account.billing, is_own) {
            return true;
        }
        let takes = (is_own || !ask.native)
            && ask
                .body
                .and_then(Body::tree)
                .is_some_and(|body| !crate::providers::google::carries_repository(body));
        let said = format!(
            "{}\0{}",
            account.key(),
            ask.session_profile.unwrap_or_default()
        );
        if !takes && self.penalties.first_note(&said) {
            tracing::info!(
                profile = %account.name,
                "its company learns from what it is sent, so it takes no repository content: skipped for this session"
            );
        }
        takes
    }

    /// Whether a target may take the main agent's work (and, in failover mode, everything a
    /// session does): an Anthropic account or the session's own login that is a master or
    /// unassigned, a Z.ai or local profile made a master, or an unassigned one in
    /// load-balancing mode.
    fn main_ok(&self, target: &Resolved, ask: &Ask<'_>) -> bool {
        let roles = &self.snapshot.roles;
        match target {
            Resolved::Session { .. } => ask.session_profile.is_none_or(|p| roles.main_capable(p)),
            Resolved::Account {
                provider: ProviderId::Anthropic,
                profile,
                ..
            } => profile.as_deref().is_some_and(|p| roles.main_capable(p)),
            Resolved::Account {
                provider: ProviderId::Local,
                name,
                ..
            } => roles.helper_for_main(Some(name)),
            Resolved::Account { profile, .. } => roles.helper_for_main(profile.as_deref()),
            // A harness login runs research subagents' tasks, never the main agent.
            Resolved::Harness { .. } => false,
        }
    }

    /// The masters' tie-break: accounts the ranking cannot order by urgency (nothing of theirs
    /// running, no deadline) follow the owner's chain; urgency decides everywhere else.
    fn chain_ties(&self, tier: Tier, out: &mut [Resolved]) {
        let chain = &self.snapshot.roles.settings.chain;
        if chain.is_empty() {
            return;
        }
        let deadlines = self.snapshot.deadlines.get(&tier);
        let slots: Vec<usize> = out
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                matches!(t, Resolved::Account { provider: ProviderId::Anthropic, profile: Some(profile), .. }
                    if deadlines.is_none_or(|d| !d.contains_key(profile)))
            })
            .map(|(at, _)| at)
            .collect();
        let mut reserves: Vec<Resolved> = slots
            .iter()
            .filter_map(|at| out.get(*at).cloned())
            .collect();
        reserves.sort_by_key(|t| {
            chain
                .iter()
                .position(|c| c == t.key())
                .unwrap_or(usize::MAX)
        });
        for (at, target) in slots.into_iter().zip(reserves) {
            if let Some(slot) = out.get_mut(at) {
                *slot = target;
            }
        }
    }

    /// A subagent conversation in load-balancing mode (owner, 21 Dec 2026: "within each role
    /// the placement is decided by the profile/account that is most urgent"). The profiles
    /// holding its role are the candidates: their Anthropic accounts whose room is running,
    /// earliest deadline first (the ranking over the tier, narrowed to the role); then the
    /// role's Z.ai and local profiles that can serve the tier (no deadline we can see, and
    /// spending them lets no Anthropic room lapse). The masters come after them: what the main
    /// agent itself would be given (`main`), so their usage is kept for the main agent. Where
    /// that meets urgency, urgency wins: a master whose room is running comes before the role's
    /// accounts with nothing running (reserve, which a new window would open), and the rest of
    /// the main agent's targets (alternates, masters in reserve) come last.
    fn place_by_role(
        &mut self,
        role: Role,
        ask: &Ask<'_>,
        excluded: &[String],
        main: Vec<Resolved>,
    ) -> Vec<Resolved> {
        let order: Vec<String> = self.snapshot.ranked_anthropic(ask.tier);
        let deadlines = self.snapshot.deadlines.get(&ask.tier);
        let (mut running, mut reserve) = (Vec::new(), Vec::new());
        for name in order {
            if !self.snapshot.roles.holds(&name, role)
                || excluded.contains(&name)
                || self.penalties.penalised(&name, self.now_ms, Some(ask.tier))
            {
                continue;
            }
            let lapsing = deadlines.is_some_and(|d| d.contains_key(&name));
            let target = Resolved::Account {
                name: "any".into(),
                provider: ProviderId::Anthropic,
                profile: Some(name),
                model: None,
                endpoint: None,
            };
            if lapsing {
                running.push(target);
            } else {
                reserve.push(target);
            }
        }
        let mut helpers: Vec<Resolved> = self
            .alternates(ask, excluded)
            .into_iter()
            .filter(|t| {
                t.owner()
                    .is_some_and(|name| self.snapshot.roles.holds(name, role))
            })
            .collect();
        if role == Role::Researcher {
            helpers.extend(self.model_targets(ask, excluded, |roles, account| {
                account.provider == ProviderId::Google
                    && roles.holds(&account.name, Role::Researcher)
            }));
        }
        // Urgency wins over "master last" where they meet: a master whose room is running (it
        // lapses at a deadline) is spent before a role holder with nothing running opens a new
        // window, and before an alternate that loses nothing by waiting.
        let (lapsing, rest): (Vec<Resolved>, Vec<Resolved>) = main.into_iter().partition(|t| {
            Self::account_of(t, ask).is_some_and(|a| deadlines.is_some_and(|d| d.contains_key(a)))
        });
        let mut out = running;
        out.extend(helpers);
        for target in lapsing.into_iter().chain(reserve).chain(rest) {
            if !out.iter().any(|t| t.key() == target.key()) {
                out.push(target);
            }
        }
        out
    }

    /// Every target the request may go to, in order; `prefer` (the
    /// conversation's last target) moves to the front when it is still there.
    pub fn choose(
        &mut self,
        ask: &Ask<'_>,
        excluded: &[String],
        prefer: Option<&str>,
    ) -> Vec<Resolved> {
        if ask.native {
            return self.for_native(ask, excluded, prefer);
        }
        let mode = self.table.anthropic;
        let mut out = Vec::new();
        for (name, target) in self.candidates(ask.tier) {
            out.extend(self.expand(&name, &target, ask, excluded, mode));
        }
        if ask.tier == Tier::T1 {
            // The user picked the strongest model: only their own login, or a profile the
            // owner made extreme, may answer. Never an alternate, never a ranked account.
            let roles = &self.snapshot.roles;
            out.retain(|t| match t {
                Resolved::Session { .. } => true,
                Resolved::Account {
                    provider: ProviderId::Anthropic,
                    profile: Some(profile),
                    ..
                } => roles.extreme(profile),
                Resolved::Account { .. } | Resolved::Harness { .. } => false,
            });
        }
        if self.snapshot.roles.in_use() {
            out.retain(|t| self.main_ok(t, ask));
            self.chain_ties(ask.tier, &mut out);
            if let (Mode::Balance, Some(role)) = (self.snapshot.roles.mode(), ask.role) {
                out = self.place_by_role(role, ask, excluded, out);
            }
        }
        if ask.role == Some(Role::Researcher)
            && ask.tier != Tier::T1
            && self.snapshot.roles.mode() == Mode::Balance
        {
            // A harness login's plan room lapses like a subscription's: the task goes there first.
            let mut first = self.harness_targets(excluded);
            first.append(&mut out);
            out = first;
        }
        if let Some(prefer) = prefer
            && let Some(at) = out
                .iter()
                .position(|t| t.key() == prefer)
                .filter(|at| *at > 0)
        {
            // The cache's home goes first unless another account's room is lapsing much sooner.
            let leave = out.first().zip(out.get(at)).is_some_and(|(first, held)| {
                Self::account_of(first, ask)
                    .zip(Self::account_of(held, ask))
                    .is_some_and(|(to, from)| self.urgent_elsewhere(ask.tier, from, to))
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
                    provider: ProviderId::Anthropic,
                    eligible: vec![Tier::T2, Tier::T3, Tier::T4],
                },
                Account {
                    name: "spent".into(),
                    provider: ProviderId::Anthropic,
                    eligible: vec![],
                },
                Account {
                    name: "gramini".into(),
                    provider: ProviderId::Anthropic,
                    eligible: vec![Tier::T3, Tier::T4],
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
                    serves: Tier::T3,
                },
                LocalServer {
                    name: "small".into(),
                    url: "http://s".into(),
                    model: "q-small".into(),
                    context_window: Some(8_000),
                    tools: false,
                    serves: Tier::T4,
                },
            ],
            ..Snapshot::default()
        }
    }

    fn ask(tier: Tier) -> Ask<'static> {
        Ask {
            tier,
            session_profile: Some("gramini"),
            native: false,
            wanted: None,
            needs_tools: false,
            prompt_tokens: 1_000,
            max_tokens: 1_000,
            role: None,
            body: None,
        }
    }

    fn keys(targets: &[Resolved]) -> Vec<String> {
        targets
            .iter()
            .map(|t| format!("{}:{}", t.kind(), t.key()))
            .collect()
    }

    #[test]
    fn a_session_started_on_a_model_server_is_served_by_it_whatever_its_tier() {
        let served = |native, on| {
            let ask = Ask {
                native,
                session_profile: Some(on),
                ..ask(Tier::T2)
            };
            let table = table(AnthropicMode::Sticky);
            let snapshot = snapshot();
            let mut picker = Picker {
                table: &table,
                snapshot: &snapshot,
                penalties: &mut Penalties::default(),
                now_ms: 1,
            };
            keys(&picker.choose(&ask, &[], None))
        };
        assert_eq!(served(true, "big").first().unwrap(), "endpoint:big");
        let is_big = |key: &String| key == "endpoint:big";
        assert!(!served(true, "gramini").iter().any(is_big), "not chosen");
        assert!(!served(false, "big").iter().any(is_big), "Claude Code's");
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
            keys(&picker.choose(&ask(Tier::T3), &[], None)),
            ["endpoint:big", "zai:glm.chinese", "session:session"],
            "T3: the T3 server (not the T4 one), then GLM, then the session"
        );
        let haiku = picker.choose(&ask(Tier::T4), &[], None);
        assert_eq!(
            keys(&haiku),
            [
                "endpoint:small",
                "endpoint:big",
                "zai:glm.chinese",
                "session:session"
            ],
            "closest tier first"
        );
        assert_eq!(
            haiku[2],
            Resolved::Account {
                name: "glm.chinese".into(),
                provider: ProviderId::Zai,
                profile: Some("chinese".into()),
                model: Some("latest:fast".into()),
                endpoint: None,
            }
        );
        let own = Ask {
            session_profile: Some("roomy"),
            ..ask(Tier::T2)
        };
        assert_eq!(
            keys(&picker.choose(&own, &[], None)),
            ["session:session"],
            "the main agent stays on its own login while it has room"
        );
        assert_eq!(
            keys(&picker.choose(&ask(Tier::T2), &[], None)),
            ["anthropic:roomy"],
            "gramini has no opus room: rotated"
        );
    }

    /// A Pro account whose window lapses in an hour, ranked before an Ultra whose deadline is `ultra_in`.
    fn lapsing(now: u64, ultra_in: Option<u64>) -> Snapshot {
        let opus = || vec![Tier::T2];
        let mut of_class = HashMap::from([("pro".to_owned(), now + 3_600_000)]);
        if let Some(later) = ultra_in {
            of_class.insert("ultra".into(), now + later);
        }
        Snapshot {
            accounts: vec![
                Account {
                    name: "pro".into(),
                    provider: ProviderId::Anthropic,
                    eligible: opus(),
                },
                Account {
                    name: "ultra".into(),
                    provider: ProviderId::Anthropic,
                    eligible: opus(),
                },
            ],
            ranked: HashMap::from([(Tier::T2, vec!["pro".to_owned(), "ultra".to_owned()])]),
            deadlines: HashMap::from([(Tier::T2, of_class)]),
            ..Snapshot::default()
        }
    }

    #[test]
    fn a_cached_conversation_moves_only_when_another_accounts_room_is_urgent() {
        let now = 10_000_000_000;
        let mut p = Penalties::default();
        let balanced = table(AnthropicMode::Balanced);
        let first = |snapshot: &Snapshot, p: &mut Penalties| {
            let mut picker = Picker {
                table: &balanced,
                snapshot,
                penalties: p,
                now_ms: now,
            };
            keys(&picker.choose(&ask(Tier::T2), &[], Some("ultra")))[0].clone()
        };
        assert_eq!(
            first(&lapsing(now, Some(5_000_000)), &mut p),
            "anthropic:ultra",
            "Pro ranks first, but an hour against 83 minutes is not urgent: the cache stays"
        );
        assert_eq!(
            first(&lapsing(now, Some(5_500_000)), &mut p),
            "anthropic:pro",
            "an hour against 92 minutes is past the margin: it moves at once"
        );
        assert_eq!(
            first(&lapsing(now, None), &mut p),
            "anthropic:pro",
            "Ultra has nothing running and Pro's room lapses: urgent, it moves at once"
        );
    }

    #[test]
    fn sticky_mode_keeps_its_own_login_until_another_accounts_room_is_urgent() {
        let now = 10_000_000_000;
        let mut p = Penalties::default();
        let sticky = table(AnthropicMode::Sticky);
        let own = Ask {
            session_profile: Some("ultra"),
            ..ask(Tier::T2)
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
            "Pro's room lapses while its own Ultra has nothing running: urgent"
        );
        let close = lapsing(now, Some(5_000_000));
        let mut picker = Picker {
            table: &sticky,
            snapshot: &close,
            penalties: &mut p,
            now_ms: now,
        };
        assert_eq!(
            keys(&picker.choose(&own, &[], Some("session"))),
            ["session:session"],
            "Pro ranks first but is not urgent: its own login and its cache stay"
        );
        let mut ultra_first = lapsing(now, Some(600_000));
        ultra_first
            .ranked
            .insert(Tier::T2, vec!["ultra".into(), "pro".into()]);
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

    /// Masters m1 (its window lapses in an hour), m2 and m3 (nothing running); researchers r1,
    /// r2 (running) and r3 (reserve); a coder; a local server holding researcher and an
    /// unassigned Z.ai profile. Every account can take sonnet work.
    fn with_roles(now: u64, mode: Mode) -> Snapshot {
        let names = ["m1", "r2", "r1", "c1", "r3", "m3", "m2"];
        let hour = 3_600_000;
        let deadlines = HashMap::from([
            ("m1".to_owned(), now + hour),
            ("r2".to_owned(), now + 2 * hour),
            ("r1".to_owned(), now + 3 * hour),
            ("c1".to_owned(), now + 4 * hour),
        ]);
        let of = |list: &[(&str, &[Role])]| {
            list.iter()
                .map(|(n, r)| ((*n).to_owned(), r.to_vec()))
                .collect::<HashMap<_, _>>()
        };
        Snapshot {
            accounts: names
                .iter()
                .map(|n| Account {
                    name: (*n).into(),
                    provider: ProviderId::Anthropic,
                    eligible: vec![Tier::T3, Tier::T2],
                })
                .collect(),
            ranked: [Tier::T3, Tier::T2]
                .iter()
                .map(|c| (*c, names.iter().map(|n| (*n).to_owned()).collect()))
                .collect(),
            deadlines: HashMap::from([(Tier::T3, deadlines.clone()), (Tier::T2, deadlines)]),
            zai: vec!["chinese".into()],
            local: vec![LocalServer {
                name: "spark".into(),
                url: "http://spark".into(),
                model: "q".into(),
                context_window: Some(131_072),
                tools: true,
                serves: Tier::T3,
            }],
            roles: RoleView {
                of: of(&[
                    ("m1", &[Role::Master]),
                    ("m2", &[Role::Master]),
                    ("m3", &[Role::Master, Role::Researcher]),
                    ("r1", &[Role::Researcher]),
                    ("r2", &[Role::Researcher, Role::Documentation]),
                    ("r3", &[Role::Researcher]),
                    ("c1", &[Role::Coding]),
                    ("spark", &[Role::Researcher]),
                ]),
                settings: Settings {
                    mode,
                    ..Settings::default()
                },
                ..RoleView::default()
            },
            ..Snapshot::default()
        }
    }

    fn subagent(role: Role) -> Ask<'static> {
        Ask {
            tier: Tier::T3,
            session_profile: Some("m1"),
            native: false,
            wanted: None,
            needs_tools: true,
            prompt_tokens: 1_000,
            max_tokens: 1_000,
            role: Some(role),
            body: None,
        }
    }

    #[test]
    fn a_subagent_goes_to_the_most_urgent_profile_holding_its_role_and_a_master_last() {
        let now = 10_000_000_000;
        let s = with_roles(now, Mode::Balance);
        let t = table(AnthropicMode::Balanced);
        let mut p = Penalties::default();
        let mut picker = Picker {
            table: &t,
            snapshot: &s,
            penalties: &mut p,
            now_ms: now,
        };
        assert_eq!(
            keys(&picker.choose(&subagent(Role::Researcher), &[], None)),
            [
                "anthropic:r2",
                "anthropic:r1",
                "endpoint:spark",
                "anthropic:m1",
                "anthropic:r3",
                "zai:glm.chinese",
                "anthropic:m3",
                "anthropic:m2"
            ],
            "three researchers with room: earliest deadline first (r2), then the local server \
             holding the role; the masters after them, except that m1's running room is spent \
             before the reserve r3 opens a new window (urgency wins)"
        );
        assert_eq!(
            keys(&picker.choose(&subagent(Role::Coding), &[], None))[0],
            "anthropic:c1"
        );
        let docs = picker.choose(&subagent(Role::Documentation), &[], None);
        assert_eq!(keys(&docs)[0], "anthropic:r2", "r2 also documents");
        let main = Ask {
            role: None,
            ..subagent(Role::Researcher)
        };
        assert_eq!(
            keys(&picker.choose(&main, &[], None)),
            [
                "zai:glm.chinese",
                "anthropic:m1",
                "anthropic:m3",
                "anthropic:m2"
            ],
            "the main agent and its helpers: masters and unassigned alternates only"
        );
    }

    /// Whose program or which account takes a child of our own harness, first of all and once
    /// everybody else has refused.
    fn child_of_native(s: &Snapshot, ask: &Ask<'_>, prefer: Option<&str>) -> [String; 2] {
        let t = table(AnthropicMode::Balanced);
        let mut p = Penalties::default();
        let mut picker = Picker {
            table: &t,
            snapshot: s,
            penalties: &mut p,
            now_ms: 10_000_000_000,
        };
        [false, true].map(|is_left| {
            let plan = picker.plan_for_native(ask, is_left, prefer);
            plan.unwrap_or_else(|| {
                let direct = picker.choose(ask, &[], prefer);
                keys(&direct).first().cloned().unwrap_or_default()
            })
        })
    }

    #[test]
    fn a_child_of_our_own_harness_works_on_the_account_of_its_role() {
        let now = 10_000_000_000;
        let s = with_roles(now, Mode::Balance);
        let child = |role| Ask {
            native: true,
            ..subagent(role)
        };
        let first = |s: &Snapshot, ask: &Ask<'_>| child_of_native(s, ask, None)[0].clone();
        assert_eq!(
            first(&s, &child(Role::Researcher)),
            "r2",
            "the researcher whose room lapses first, and not the account of the parent"
        );
        assert_eq!(
            first(&s, &child(Role::Coding)),
            "c1",
            "one with nothing running is the coder there is"
        );
        // A conversation stays with the holder that has its cache.
        let kept = child_of_native(&s, &child(Role::Researcher), Some("spark"));
        assert_eq!(kept, ["endpoint:spark", "r2"]);
        // Its room is not running, so an account that loses nothing by waiting goes before it.
        let mut idle = with_roles(now, Mode::Balance);
        idle.deadlines.clear();
        assert_eq!(first(&idle, &child(Role::Researcher)), "endpoint:spark");
        let of_a_key = Ask {
            session_profile: Some("chinese"),
            ..child(Role::Researcher)
        };
        assert_eq!(first(&idle, &of_a_key), "endpoint:spark");
        // Nobody holds the role: as before, the account that the parent works on.
        let mut nobody = with_roles(now, Mode::Balance);
        nobody.roles.of.retain(|name, _| name != "c1");
        assert_eq!(first(&nobody, &child(Role::Coding)), "m1");
        // The lead itself, one master for all of it, the strongest model, and no roles at all.
        let lead = Ask {
            role: None,
            ..child(Role::Coding)
        };
        assert_eq!(first(&s, &lead), "m1");
        let failover = with_roles(now, Mode::Failover);
        assert_eq!(first(&failover, &child(Role::Coding)), "m1");
        let strongest = Ask {
            tier: Tier::T1,
            ..child(Role::Coding)
        };
        assert_ne!(first(&s, &strongest), "c1");
        let mut without = with_roles(now, Mode::Balance);
        without.roles.of.clear();
        assert_eq!(first(&without, &child(Role::Coding)), "m1");
    }

    #[test]
    fn a_profile_that_runs_no_sessions_is_no_place_for_a_lead_of_our_own_harness() {
        let now = 10_000_000_000;
        let s = with_roles(now, Mode::Balance);
        let t = table(AnthropicMode::Balanced);
        let mut p = Penalties::default();
        let mut picker = Picker {
            table: &t,
            snapshot: &s,
            penalties: &mut p,
            now_ms: now,
        };
        let lead = Ask {
            native: true,
            role: None,
            ..subagent(Role::Coding)
        };
        assert_eq!(
            keys(&picker.choose(&lead, &[], None)),
            ["zai:glm.chinese"],
            "the server that holds only a role is left to that role"
        );
        let started_there = Ask {
            session_profile: Some("spark"),
            ..lead
        };
        let own = keys(&picker.choose(&started_there, &[], None));
        assert_eq!(own[0], "endpoint:spark", "where it was started, it stays");
    }

    #[test]
    fn a_role_with_nothing_left_falls_back_to_the_master() {
        let now = 10_000_000_000;
        let s = with_roles(now, Mode::Balance);
        let t = table(AnthropicMode::Sticky);
        let mut p = Penalties::default();
        for spent in ["r1", "r2", "r3"] {
            p.penalise(spent, Some(60_000), "quota", now, Some(Tier::T3), None);
        }
        let mut picker = Picker {
            table: &t,
            snapshot: &s,
            penalties: &mut p,
            now_ms: now,
        };
        let placed = picker.choose(&subagent(Role::Researcher), &["spark".into()], None);
        assert_eq!(
            keys(&placed),
            ["session:session", "zai:glm.chinese"],
            "every researcher sits out: the master, its own login first because its room is \
             running, then the unassigned alternate"
        );
        let own_researcher = Ask {
            session_profile: Some("r1"),
            role: None,
            tier: Tier::T2,
            ..subagent(Role::Researcher)
        };
        assert_eq!(
            keys(&picker.choose(&own_researcher, &[], None)),
            ["anthropic:m1", "anthropic:m3", "anthropic:m2"],
            "a session started on a researcher runs its main agent on the masters"
        );
    }

    #[test]
    fn a_cached_subagent_conversation_stays_until_another_holder_is_urgent() {
        let now = 10_000_000_000;
        let t = table(AnthropicMode::Balanced);
        let mut p = Penalties::default();
        let mut s = with_roles(now, Mode::Balance);
        let mut first = |s: &Snapshot| {
            let mut picker = Picker {
                table: &t,
                snapshot: s,
                penalties: &mut p,
                now_ms: now,
            };
            keys(&picker.choose(&subagent(Role::Researcher), &[], Some("r1")))[0].clone()
        };
        assert_eq!(
            first(&s),
            "anthropic:r1",
            "r2 ranks first, but two hours against three is not urgent: the cache stays"
        );
        for of_class in s.deadlines.values_mut() {
            of_class.insert("r2".into(), now + 6_800_000);
        }
        assert_eq!(
            first(&s),
            "anthropic:r2",
            "r2's room lapses in under 1/1.5 of r1's time: it moves at once"
        );
    }

    #[test]
    fn failover_keeps_a_session_on_masters_and_steps_to_the_next_most_urgent() {
        let now = 10_000_000_000;
        let mut s = with_roles(now, Mode::Failover);
        s.roles.settings.chain = vec!["m2".into(), "m3".into()];
        let t = table(AnthropicMode::Sticky);
        let mut p = Penalties::default();
        let main = Ask {
            tier: Tier::T2,
            role: None,
            ..subagent(Role::Researcher)
        };
        let mut picker = Picker {
            table: &t,
            snapshot: &s,
            penalties: &mut p,
            now_ms: now,
        };
        assert_eq!(
            keys(&picker.choose(&main, &[], None)),
            ["session:session"],
            "the active master's own login"
        );
        assert_eq!(
            keys(&picker.choose(&subagent(Role::Researcher), &[], None)),
            ["session:session"],
            "a subagent too: no researcher, no alternate, never a non-master"
        );
        picker.penalties.penalise(
            "m1",
            Some(3_600_000),
            "quota 429",
            now,
            Some(Tier::T2),
            None,
        );
        assert_eq!(
            keys(&picker.choose(&main, &[], None)),
            ["anthropic:m2", "anthropic:m3"],
            "m1 refused with a quota 429: the next masters, the chain ordering the two with \
             nothing running"
        );
        let mut lapsing = with_roles(now, Mode::Failover);
        lapsing.roles.settings.chain = vec!["m2".into(), "m3".into()];
        for of_class in lapsing.deadlines.values_mut() {
            of_class.insert("m3".into(), now + 7_200_000);
        }
        let mut picker = Picker {
            table: &t,
            snapshot: &lapsing,
            penalties: &mut p,
            now_ms: now,
        };
        assert_eq!(
            keys(&picker.choose(&main, &[], None)),
            ["anthropic:m3", "anthropic:m2"],
            "m3's room is running: urgency decides before the chain"
        );
    }

    #[test]
    fn without_roles_nothing_changes() {
        let now = 10_000_000_000;
        let mut s = with_roles(now, Mode::Failover);
        s.roles = RoleView::default();
        let t = table(AnthropicMode::Balanced);
        let mut p = Penalties::default();
        let mut picker = Picker {
            table: &t,
            snapshot: &s,
            penalties: &mut p,
            now_ms: now,
        };
        assert_eq!(
            keys(&picker.choose(&subagent(Role::Researcher), &[], None))[..3],
            ["endpoint:spark", "zai:glm.chinese", "anthropic:m1"],
            "an attributed subagent follows the route table as before"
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
            ..ask(Tier::T2)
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
            keys(&picker.choose(&ask(Tier::T3), &["roomy".into()], None))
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
            ..ask(Tier::T4)
        };
        assert_eq!(
            keys(&picker.choose(&tools, &[], None)),
            ["endpoint:big", "session:session"],
            "small has no tools; GLM sits out"
        );
        let long = Ask {
            prompt_tokens: 7_500,
            ..ask(Tier::T4)
        };
        assert_eq!(
            keys(&picker.choose(&long, &["big".into()], None)),
            ["session:session"],
            "past small's context; big tried"
        );
    }

    #[test]
    fn penalises_account_wide_or_per_tier_as_node_does() {
        let mut p = Penalties::default();
        p.penalise("roomy", None, "no length", 100, None, None);
        assert!(
            !p.penalised("roomy", 100, None),
            "an account penalty of unknown length is none"
        );
        p.penalise("roomy", None, "fable spent", 100, Some(Tier::T1), None);
        assert!(p.penalised("roomy", 101, Some(Tier::T1)));
        assert!(
            !p.penalised("roomy", 101, Some(Tier::T2)),
            "other tiers still served"
        );
        assert!(
            p.penalised("roomy", 100 + 1_799_999, Some(Tier::T1)),
            "30 min when the reset is unknown"
        );
        assert!(!p.penalised("roomy", 100 + 1_800_000, Some(Tier::T1)));
        p.penalise(
            "roomy",
            None,
            "tier reset known",
            0,
            Some(Tier::T2),
            Some(5_000),
        );
        assert!(
            p.penalised("roomy", 4_999, Some(Tier::T2))
                && !p.penalised("roomy", 5_000, Some(Tier::T2))
        );
        p.penalise("roomy", Some(10), "quota", 0, None, None);
        assert!(
            p.penalised("roomy", 5, Some(Tier::T4)),
            "account-wide covers every tier"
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
            keys(&picker.choose(&ask(Tier::T4), &[], Some("glm.chinese")))[0],
            "zai:glm.chinese"
        );
        assert_eq!(
            keys(&picker.choose(&ask(Tier::T4), &[], Some("gone")))[0],
            "endpoint:small",
            "absent: no change"
        );
        assert!(
            Tier::T3.serves(Tier::T4) && !Tier::T4.serves(Tier::T3) && Tier::T2.serves(Tier::T5)
        );
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    fn ask() -> Ask<'static> {
        Ask {
            tier: Tier::T4,
            session_profile: None,
            native: false,
            wanted: None,
            needs_tools: false,
            prompt_tokens: 100,
            max_tokens: 100,
            role: None,
            body: None,
        }
    }

    fn keys(targets: &[Resolved]) -> Vec<String> {
        targets.iter().map(|t| t.key().to_owned()).collect()
    }

    fn picker_state(locked: &[&str]) -> (RouteTable, Snapshot) {
        let local = |name: &str| LocalServer {
            name: name.into(),
            url: "http://s".into(),
            model: "m".into(),
            context_window: None,
            tools: true,
            serves: Tier::T4,
        };
        let mut table = RouteTable::default();
        table.targets.push((
            "glm".into(),
            Target::Zai {
                zai_profile: Some("chinese".into()),
                model: "latest".into(),
            },
        ));
        table.targets.push((
            "pin".into(),
            Target::Anthropic {
                profile: "work".into(),
                model: None,
                model_key: false,
            },
        ));
        for (tier, route) in &mut table.routes {
            if *tier == Tier::T4 {
                *route = vec!["glm".into(), "pin".into(), "alternates".into()];
            }
        }
        let snapshot = Snapshot {
            zai: ["chinese", "other"]
                .into_iter()
                .filter(|n| !locked.contains(n))
                .map(str::to_owned)
                .collect(),
            local: ["big", "small"]
                .into_iter()
                .filter(|n| !locked.contains(n))
                .map(local)
                .collect(),
            locked: locked.iter().map(|n| (*n).to_owned()).collect(),
            ..Snapshot::default()
        };
        (table, snapshot)
    }

    #[test]
    fn locked_profiles_are_skipped_as_targets_and_in_the_alternates() {
        let mut penalties = Penalties::default();
        let (table, snapshot) = picker_state(&[]);
        let mut picker = Picker {
            table: &table,
            snapshot: &snapshot,
            penalties: &mut penalties,
            now_ms: 1,
        };
        let all = keys(&picker.choose(&ask(), &[], None));
        for name in ["glm", "work", "big", "small", "glm.chinese", "glm.other"] {
            assert!(all.iter().any(|k| k == name), "{name} in {all:?}");
        }
        let (table, snapshot) = picker_state(&["chinese", "work", "small", "other"]);
        let mut picker = Picker {
            table: &table,
            snapshot: &snapshot,
            penalties: &mut penalties,
            now_ms: 1,
        };
        assert_eq!(keys(&picker.choose(&ask(), &[], None)), ["big"]);
    }
}

#[cfg(test)]
mod tier_tests {
    use super::*;

    fn account(name: &str, provider: ProviderId, eligible: &[Tier]) -> Account {
        Account {
            name: name.into(),
            provider,
            eligible: eligible.to_vec(),
        }
    }

    /// `own` (the session's login), `x1` a master and `x2` an extreme profile, a Z.ai profile
    /// and a server that stands in for T4; every Anthropic account has room for every tier.
    fn snapshot(extreme: bool) -> Snapshot {
        let all = Tier::ALL;
        let roles = if extreme {
            RoleView {
                of: HashMap::from([
                    ("own".to_owned(), vec![Role::Master]),
                    ("x1".to_owned(), vec![Role::Master]),
                    ("x2".to_owned(), vec![Role::Extreme]),
                ]),
                ..RoleView::default()
            }
        } else {
            RoleView::default()
        };
        Snapshot {
            accounts: vec![
                account("own", ProviderId::Anthropic, &all),
                account("x1", ProviderId::Anthropic, &all),
                account("x2", ProviderId::Anthropic, &all),
                account("glm", ProviderId::Zai, &all),
            ],
            ranked: all
                .into_iter()
                .map(|t| {
                    let order = ["x1", "glm", "x2", "own"].map(str::to_owned);
                    (t, order.to_vec())
                })
                .collect(),
            zai: vec!["glm".into()],
            local: vec![LocalServer {
                name: "ml".into(),
                url: "http://ml".into(),
                model: "q".into(),
                context_window: None,
                tools: true,
                serves: Tier::T4,
            }],
            roles,
            ..Snapshot::default()
        }
    }

    fn ask(tier: Tier) -> Ask<'static> {
        Ask {
            tier,
            session_profile: Some("own"),
            native: false,
            wanted: None,
            needs_tools: false,
            prompt_tokens: 100,
            max_tokens: 100,
            role: None,
            body: None,
        }
    }

    fn order(table: &RouteTable, snapshot: &Snapshot, tier: Tier) -> Vec<String> {
        let mut penalties = Penalties::default();
        let mut picker = Picker {
            table,
            snapshot,
            penalties: &mut penalties,
            now_ms: 1,
        };
        picker
            .choose(&ask(tier), &[], None)
            .iter()
            .map(|t| format!("{}:{}", t.kind(), t.key()))
            .collect()
    }

    #[test]
    fn t1_work_stays_on_the_session_even_where_the_table_sends_it_to_the_alternates() {
        let mut table = RouteTable::default();
        for (tier, route) in &mut table.routes {
            if *tier == Tier::T1 {
                *route = vec!["alternates".into(), "any".into(), "session".into()];
            }
        }
        assert_eq!(
            order(&table, &snapshot(false), Tier::T1),
            ["session:session"],
            "no alternate and no ranked account that is not extreme"
        );
        assert_eq!(
            order(&table, &snapshot(true), Tier::T1),
            ["anthropic:x2", "session:session"],
            "an extreme profile may take it; a master may not"
        );
        // The same table gives T4 work to everything.
        assert_eq!(
            order(&table, &snapshot(false), Tier::T4),
            ["endpoint:ml", "zai:glm.glm", "session:session"]
        );
    }

    #[test]
    fn a_pinned_profile_that_is_not_extreme_gets_no_t1_work() {
        let mut table = RouteTable::default();
        table.targets.push((
            "pin".into(),
            Target::Anthropic {
                profile: "x1".into(),
                model: None,
                model_key: false,
            },
        ));
        for (tier, route) in &mut table.routes {
            if *tier == Tier::T1 {
                *route = vec!["pin".into(), "session".into()];
            }
        }
        assert_eq!(
            order(&table, &snapshot(true), Tier::T1),
            ["session:session"]
        );
    }

    #[test]
    fn a_server_answers_its_stand_in_tier_and_weaker_and_the_weakest_that_does_goes_first() {
        let mut snapshot = snapshot(false);
        snapshot.local.push(LocalServer {
            name: "big".into(),
            url: "http://big".into(),
            model: "q2".into(),
            context_window: None,
            tools: true,
            serves: Tier::T2,
        });
        let table = RouteTable::default();
        assert_eq!(
            order(&table, &snapshot, Tier::T3),
            ["endpoint:big", "zai:glm.glm", "session:session"],
            "the T4 server does not answer T3 work"
        );
        assert_eq!(
            order(&table, &snapshot, Tier::T4),
            [
                "endpoint:ml",
                "endpoint:big",
                "zai:glm.glm",
                "session:session"
            ]
        );
    }

    #[test]
    fn a_penalty_binds_the_tiers_of_its_window_and_sitting_out_names_them() {
        let mut penalties = Penalties::default();
        penalties.penalise(
            "x1",
            Some(1000),
            "Opus week spent",
            10,
            Some(Tier::T2),
            None,
        );
        assert!(penalties.penalised("x1", 20, Some(Tier::T2)));
        assert!(
            !penalties.penalised("x1", 20, Some(Tier::T3)),
            "other tiers still served"
        );
        assert!(!penalties.penalised("x1", 20, None), "not the account");
        let out = penalties.sitting_out(20);
        assert_eq!(out[0].1, Some(Tier::T2));
        assert!(!penalties.penalised("x1", 5_000, Some(Tier::T2)), "ended");
    }

    #[test]
    fn extreme_runs_a_session_but_a_researcher_does_not() {
        let roles = RoleView {
            of: HashMap::from([
                ("e".to_owned(), vec![Role::Extreme]),
                ("r".to_owned(), vec![Role::Researcher]),
            ]),
            ..RoleView::default()
        };
        assert!(roles.main_capable("e") && roles.main_capable("unassigned"));
        assert!(!roles.main_capable("r"));
        assert!(roles.extreme("e") && !roles.extreme("r") && !roles.extreme("unassigned"));
        assert_eq!(roles.tier_of(Role::Extreme), Tier::T1);
        assert_eq!(roles.tier_of(Role::Documentation), Tier::T4);
    }
}

#[cfg(test)]
mod research_tests {
    use super::*;

    fn table(anthropic: AnthropicMode) -> RouteTable {
        RouteTable {
            anthropic,
            ..RouteTable::default()
        }
    }

    fn ask(tier: Tier) -> Ask<'static> {
        Ask {
            tier,
            session_profile: Some("main"),
            native: false,
            wanted: None,
            needs_tools: false,
            prompt_tokens: 1_000,
            max_tokens: 1_000,
            role: None,
            body: None,
        }
    }

    fn keys(targets: &[Resolved]) -> Vec<String> {
        targets
            .iter()
            .map(|t| format!("{}:{}", t.kind(), t.key()))
            .collect()
    }

    /// Research placement: a harness login, a Google profile, and an Anthropic researcher.
    fn research_snapshot(billing: Billing) -> Snapshot {
        let account = |name: &str, provider, eligible: &[Tier]| Account {
            name: name.into(),
            provider,
            eligible: eligible.to_vec(),
        };
        let tiers = [Tier::T2, Tier::T3, Tier::T4];
        Snapshot {
            accounts: vec![
                account("main", ProviderId::Anthropic, &tiers),
                account("scout", ProviderId::Anthropic, &tiers),
                account("gem", ProviderId::Google, &[Tier::T3, Tier::T4]),
            ],
            ranked: tiers
                .iter()
                .map(|t| {
                    (
                        *t,
                        vec!["gem".to_owned(), "main".to_owned(), "scout".to_owned()],
                    )
                })
                .collect(),
            models: vec![ModelAccount {
                name: "gem".into(),
                provider: ProviderId::Google,
                identity: "google:gem-proj".into(),
                billing,
                models: vec![
                    ("gemini-4-hydrogen".into(), Some(Tier::T3)),
                    ("gemini-4-neon".into(), Some(Tier::T2)),
                ],
            }],
            harness: vec!["agy1".into()],
            roles: RoleView {
                of: HashMap::from([
                    ("main".to_owned(), vec![Role::Master]),
                    ("scout".to_owned(), vec![Role::Researcher]),
                    ("gem".to_owned(), vec![Role::Researcher]),
                ]),
                ..RoleView::default()
            },
            ..Snapshot::default()
        }
    }

    fn research(tier: Tier, body: Option<&Body>) -> Ask<'_> {
        Ask {
            role: Some(Role::Researcher),
            session_profile: Some("main"),
            body,
            ..ask(tier)
        }
    }

    fn plain_question() -> Body {
        Body::from(
            &serde_json::json!({ "messages": [{ "role": "user", "content": "What changed in Rust 2024?" }] }),
        )
    }

    fn repository_work() -> Body {
        Body::from(&serde_json::json!({ "messages": [
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "t", "name": "Read", "input": {} }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "fn main() {}" }] },
        ] }))
    }

    fn research_order(
        snapshot: &Snapshot,
        ask: &Ask<'_>,
        penalties: &mut Penalties,
    ) -> Vec<String> {
        let table = table(AnthropicMode::Sticky);
        let mut picker = Picker {
            table: &table,
            snapshot,
            penalties,
            now_ms: 1,
        };
        keys(&picker.choose(ask, &[], None))
    }

    #[test]
    fn a_research_subagent_goes_to_the_harness_first_then_google_then_its_role_holder() {
        let snapshot = research_snapshot(Billing::Metered {
            daily_budget_usd: 5.0,
        });
        let body = plain_question();
        let order = research_order(
            &snapshot,
            &research(Tier::T4, Some(&body)),
            &mut Penalties::default(),
        );
        assert_eq!(
            order,
            [
                "harness:agy.agy1",
                "google:google.gem",
                "anthropic:scout",
                "session:session"
            ],
            "the main agent's own login stays behind the research targets, never ahead"
        );
        // The same request from the main agent (no role) sees none of them.
        let main = Ask {
            role: None,
            ..research(Tier::T4, Some(&body))
        };
        assert_eq!(
            research_order(&snapshot, &main, &mut Penalties::default()),
            ["session:session"]
        );
    }

    #[test]
    fn google_is_offered_the_cheapest_model_that_serves_the_tier_and_never_t1_work() {
        let snapshot = research_snapshot(Billing::Metered {
            daily_budget_usd: 5.0,
        });
        let profile = snapshot.models.first().unwrap();
        assert_eq!(
            profile.model_for(Tier::T2),
            Some("gemini-4-neon"),
            "only Neon serves T2"
        );
        assert_eq!(
            profile.model_for(Tier::T3),
            Some("gemini-4-hydrogen"),
            "Hydrogen serves T3 and costs less than Neon"
        );
        assert_eq!(profile.model_for(Tier::T4), Some("gemini-4-hydrogen"));
        assert_eq!(profile.model_for(Tier::T1), None, "nothing here is T1");
        let body = plain_question();
        let table = table(AnthropicMode::Sticky);
        let mut penalties = Penalties::default();
        let mut picker = Picker {
            table: &table,
            snapshot: &snapshot,
            penalties: &mut penalties,
            now_ms: 1,
        };
        let for_t3 = picker.choose(&research(Tier::T3, Some(&body)), &[], None);
        assert!(for_t3.iter().any(|t| matches!(t, Resolved::Account {
            provider: ProviderId::Google, model: Some(m), .. } if m == "gemini-4-hydrogen")));
        let t1 = picker.choose(&research(Tier::T1, Some(&body)), &[], None);
        assert!(
            t1.iter().all(|t| matches!(t, Resolved::Session { .. })),
            "fable work stays on the owner's own login: {t1:?}"
        );
    }

    #[test]
    fn a_free_google_profile_is_skipped_for_repository_content_and_the_skip_is_noted_once() {
        let snapshot = research_snapshot(Billing::Free);
        let (plain, repo) = (plain_question(), repository_work());
        let mut penalties = Penalties::default();
        assert!(
            research_order(&snapshot, &research(Tier::T3, Some(&plain)), &mut penalties)
                .contains(&"google:google.gem".to_owned()),
            "a documentation question is not repository content"
        );
        for _ in 0..3 {
            let order = research_order(&snapshot, &research(Tier::T3, Some(&repo)), &mut penalties);
            assert!(
                !order.contains(&"google:google.gem".to_owned()),
                "{order:?}"
            );
        }
        assert!(
            !penalties.first_note("google.gem\0main"),
            "noted the first time it was skipped, so not again"
        );
        let paid = research_snapshot(Billing::Credits {
            monthly_usd: 10.0,
            rollover_months: 12,
        });
        assert!(
            research_order(
                &paid,
                &research(Tier::T3, Some(&repo)),
                &mut Penalties::default()
            )
            .contains(&"google:google.gem".to_owned()),
            "a billing-enabled key may see repository content"
        );
    }

    #[test]
    fn a_plan_whose_company_learns_takes_code_only_from_a_session_started_on_it() {
        let mut snapshot = research_snapshot(Billing::Subscription { weight: 1.0 });
        let provider = ProviderId::Keyed("google-ai-plan");
        snapshot.models[0].provider = provider;
        snapshot.accounts[2].provider = provider;
        let gem = format!("{provider}:{}", snapshot.models[0].key());
        let (plain, repo) = (plain_question(), repository_work());
        let sent = |snapshot: &Snapshot, body, native, session_profile| {
            let ask = Ask {
                native,
                session_profile: Some(session_profile),
                ..research(Tier::T3, Some(body))
            };
            research_order(snapshot, &ask, &mut Penalties::default()).contains(&gem)
        };
        assert!(
            sent(&snapshot, &repo, true, "gem"),
            "agreed to at its sign-in"
        );
        assert!(!sent(&snapshot, &repo, true, "main"), "another's work");
        assert!(!sent(&snapshot, &repo, false, "main"));
        assert!(
            !sent(&snapshot, &plain, true, "main"),
            "our own harness always sends the project's instructions"
        );
        assert!(
            sent(&snapshot, &plain, false, "main"),
            "a question of the web"
        );
        for provider in [ProviderId::Keyed("openai"), ProviderId::Google] {
            snapshot.models[0].provider = provider;
            snapshot.accounts[2].provider = provider;
            let gem = format!("{provider}:{}", snapshot.models[0].key());
            let order = research_order(
                &snapshot,
                &research(Tier::T3, Some(&repo)),
                &mut Penalties::default(),
            );
            assert!(order.contains(&gem), "paid for, so nobody learns from it");
        }
    }

    #[test]
    fn a_harness_login_with_no_room_a_tried_one_and_a_sitting_out_one_are_not_offered() {
        let body = plain_question();
        let mut snapshot = research_snapshot(Billing::Free);
        snapshot.harness.clear();
        let mut penalties = Penalties::default();
        assert!(
            !research_order(&snapshot, &research(Tier::T4, Some(&body)), &mut penalties)
                .iter()
                .any(|k| k.starts_with("harness:")),
            "no login with room"
        );
        snapshot.harness = vec!["agy1".into()];
        penalties.penalise("agy.agy1", Some(60_000), "needs a sign-in", 1, None, None);
        assert!(
            !research_order(&snapshot, &research(Tier::T4, Some(&body)), &mut penalties)
                .iter()
                .any(|k| k.starts_with("harness:")),
            "sitting out"
        );
        let table = table(AnthropicMode::Sticky);
        let mut fresh = Penalties::default();
        let mut picker = Picker {
            table: &table,
            snapshot: &snapshot,
            penalties: &mut fresh,
            now_ms: 1,
        };
        let tried = picker.choose(
            &research(Tier::T4, Some(&body)),
            &["agy.agy1".to_owned()],
            None,
        );
        assert!(
            !keys(&tried).iter().any(|k| k.starts_with("harness:")),
            "already tried"
        );
    }

    #[test]
    fn research_placement_is_part_of_load_balancing_only() {
        let mut snapshot = research_snapshot(Billing::Free);
        snapshot.roles.settings.mode = Mode::Failover;
        let body = plain_question();
        let order = research_order(
            &snapshot,
            &research(Tier::T4, Some(&body)),
            &mut Penalties::default(),
        );
        assert!(
            !order
                .iter()
                .any(|k| k.starts_with("harness:") || k.starts_with("google:")),
            "failover mode has no role placement: {order:?}"
        );
    }
}
