//! Whom weak work goes to before a subscription: the owner's own servers, then GLM.

use std::cmp::Reverse;

use super::{Ask, LocalServer, Picker, Resolved, endpoint_refusal};
use crate::model::tiers::Tier;
use crate::providers::ProviderId;

impl Picker<'_> {
    /// Local servers that answer the tier (the weakest that does first), then GLM per Z.ai profile.
    pub(super) fn helpers(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved> {
        let mut out = self.own_servers(ask, excluded);
        out.extend(self.glm(ask, excluded));
        out
    }

    /// A server that a session of our own was started on serves it with what it has.
    fn own_servers(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved> {
        let is_for = |server: &&LocalServer| {
            let is_own = ask.native && ask.session_profile == Some(&*server.name);
            is_own || server.serves.serves(ask.tier)
        };
        let mut servers: Vec<_> = self.snapshot.local.iter().filter(is_for).collect();
        servers.sort_by_key(|server| Reverse(server.serves));
        servers.retain(|server| !self.is_out(&server.name, excluded) && can_take(server, ask));
        servers.into_iter().map(target_of).collect()
    }

    fn glm(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved> {
        let model = if ask.tier >= Tier::T4 {
            "latest:fast"
        } else {
            "latest"
        };
        let mut out = Vec::new();
        for profile in &self.snapshot.zai {
            let name = format!("glm.{profile}");
            if self.is_spent(profile) || self.is_out(&name, excluded) {
                continue;
            }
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

    /// Whether an account's window is used up: it would only refuse, once a minute until its reset.
    /// One that has room for weaker work only, or whose models are not known yet, is not.
    fn is_spent(&self, account: &str) -> bool {
        let mut accounts = self.snapshot.accounts.iter();
        accounts.any(|one| one.name == account && one.eligible.is_empty())
    }

    /// Whether a target sits out or was tried already.
    fn is_out(&mut self, name: &str, excluded: &[String]) -> bool {
        self.penalties.penalised(name, self.now_ms, None) || excluded.iter().any(|one| one == name)
    }
}

fn can_take(server: &LocalServer, ask: &Ask<'_>) -> bool {
    let refusal = endpoint_refusal(server, ask);
    if let Some(why) = &refusal {
        tracing::debug!(server = %server.name, %why, "an endpoint cannot take this request");
    }
    refusal.is_none()
}

fn target_of(server: &LocalServer) -> Resolved {
    Resolved::Account {
        name: server.name.clone(),
        provider: ProviderId::Local,
        profile: None,
        model: Some(server.model.clone()),
        endpoint: Some(server.url.clone()),
    }
}
