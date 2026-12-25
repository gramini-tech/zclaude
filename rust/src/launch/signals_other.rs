//! Signal handling for a launch where there is no SIGHUP and no signal to pass on (Windows):
//! Ctrl-C reaches every process on the console, claude included, so cdeck only stays alive
//! until its child has ended and passes the exit code on.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use signal_hook::consts::{SIGINT, SIGTERM};

/// Keeps SIGINT and SIGTERM from ending cdeck while claude runs; dropping it restores them.
pub struct SignalGuard {
    ids: Vec<signal_hook::SigId>,
}

impl SignalGuard {
    pub fn new(_forward: bool, _exited: &Arc<AtomicBool>) -> Self {
        let ignored = Arc::new(AtomicBool::new(false));
        let ids = [SIGINT, SIGTERM]
            .into_iter()
            .filter_map(|signal| signal_hook::flag::register(signal, Arc::clone(&ignored)).ok())
            .collect();
        Self { ids }
    }

    /// The child is running: nothing is passed on here.
    #[expect(clippy::unused_self)] // as the one for Unix
    pub fn spawned(&self, _pid: u32) {}
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}
