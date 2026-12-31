//! This machine's own files and the fleet's store, made the same by the daemon.

use std::sync::Arc;

use super::Links;
use crate::accounts::copies::Folders;
use crate::accounts::{busy, support};
use crate::fleet::keys::Public;
use crate::fleet::store::Sealed;
use crate::mirror::{self, Settled};
use crate::model::api::Ctx;
use crate::model::keychain::SystemKeychain;
use crate::model::pool;
use crate::router::server::Router;

impl Links {
    /// Whether something was not done the last time.
    pub(super) fn has_more_to_do(&self) -> bool {
        let state = self.state();
        state.fault.is_some() || state.settled.waits || !state.settled.hindered.is_empty()
    }

    /// Make this machine's accounts and choices and the store the same, and lay the fleet's logins
    /// where Claude Code looks for them.
    pub(super) async fn settle(self: &Arc<Self>, router: &Arc<Router>) {
        let work = |ctx: &Ctx<'_>| mirror::settle(ctx).map(|settled| with_logins(ctx, settled));
        let settled = self.on_this_machine(router, work).await;
        let settled = settled.unwrap_or_else(|why| Settled {
            hindered: vec![why],
            ..Settled::default()
        });
        for why in &settled.hindered {
            tracing::warn!(%why, "this machine and the fleet's store differ");
        }
        let gave = settled.gave;
        self.state().settled = settled;
        if gave {
            self.read_again(router).await;
        }
    }

    /// Become a machine of the fleet of `theirs`, which the machine `by` gave.
    pub(super) async fn comes_in(
        self: &Arc<Self>,
        router: &Arc<Router>,
        theirs: Sealed,
        by: Public,
    ) -> Result<(), String> {
        let join = move |ctx: &Ctx<'_>| mirror::join(ctx, &theirs, &by);
        let joined = self.on_this_machine(router, join).await;
        self.read_again(router).await;
        joined
    }

    async fn on_this_machine<T: Send + 'static>(
        &self,
        router: &Arc<Router>,
        work: impl FnOnce(&Ctx<'_>) -> T + Send + 'static,
    ) -> T {
        let (home, env, router) = (self.home.clone(), self.env.clone(), Arc::clone(router));
        let work = move || {
            work(&Ctx {
                home: &home,
                env: &env,
                emit: &|event| router.control.events.emit(event),
            })
        };
        pool::blocking(work).await
    }
}

fn with_logins(ctx: &Ctx<'_>, mut settled: Settled) -> Settled {
    let folders = Folders {
        home: ctx.home,
        env: ctx.env,
        kc: &SystemKeychain,
    };
    let registry = support::registry(ctx.home);
    let (hindered, waits) = folders.keep(&registry, &busy::asked(ctx.home, &registry));
    settled.hindered.extend(hindered);
    settled.waits |= waits;
    settled
}
