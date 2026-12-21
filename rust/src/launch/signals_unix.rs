//! Signal handling for a launch on unix, for as long as the child runs; dropping the guard
//! restores the defaults. It is set up before the child is spawned, so no signal falls between
//! the spawn and the handlers: one that would have killed zclaude there would leave claude
//! running on a terminal the shell has taken back.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

pub struct SignalGuard {
    ids: Vec<signal_hook::SigId>,
    forwarder: Option<(signal_hook::iterator::Handle, std::thread::JoinHandle<()>)>,
    /// The child's pid once spawned (0 before), for the forwarder.
    child: Arc<AtomicU32>,
    /// A signal the forwarder took before there was a child to pass it to (0: none).
    early: Arc<AtomicI32>,
}

impl SignalGuard {
    pub fn new(forward: bool, exited: &Arc<AtomicBool>) -> Self {
        let child = Arc::new(AtomicU32::new(0));
        let early = Arc::new(AtomicI32::new(0));
        if !forward {
            let ignored = Arc::new(AtomicBool::new(false));
            let ids = [SIGINT, SIGTERM]
                .into_iter()
                .filter_map(|signal| signal_hook::flag::register(signal, Arc::clone(&ignored)).ok())
                .collect();
            return Self {
                ids,
                forwarder: None,
                child,
                early,
            };
        }
        let Ok(mut signals) = Signals::new([SIGINT, SIGTERM, SIGHUP]) else {
            return Self {
                ids: Vec::new(),
                forwarder: None,
                child,
                early,
            };
        };
        let handle = signals.handle();
        let exited = Arc::clone(exited);
        let (to, held) = (Arc::clone(&child), Arc::clone(&early));
        let thread = std::thread::spawn(move || {
            for signal in signals.forever() {
                match to.load(Ordering::SeqCst) {
                    0 => held.store(signal, Ordering::SeqCst),
                    pid if !exited.load(Ordering::Relaxed) => pass(pid, signal),
                    _ => {}
                }
            }
        });
        Self {
            ids: Vec::new(),
            forwarder: Some((handle, thread)),
            child,
            early,
        }
    }

    /// The child is running: the forwarder may reach it, and a signal held for it goes now.
    pub fn spawned(&self, pid: u32) {
        self.child.store(pid, Ordering::SeqCst);
        match self.early.swap(0, Ordering::SeqCst) {
            0 => {}
            signal => pass(pid, signal),
        }
    }
}

fn pass(pid: u32, signal: i32) {
    if let (Ok(number), Ok(pid)) = (Signal::try_from(signal), i32::try_from(pid)) {
        let _ = kill(Pid::from_raw(pid), number);
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
        if let Some((handle, thread)) = self.forwarder.take() {
            handle.close();
            let _ = thread.join();
        }
    }
}
