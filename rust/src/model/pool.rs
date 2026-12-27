//! Work that holds its thread for a moment: reading the disk, computing. An async caller has it done
//! beside the runtime, on the pool that `tokio::fs` uses too, as no system here reads files any other
//! way. Whatever waits, for a program, the network or a person, is awaited and never put here.

use std::cell::Cell;

use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::task::{JoinHandle, spawn_blocking};

thread_local! {
    /// Whether this is a thread of the pool.
    static IS_BESIDE: Cell<bool> = const { Cell::new(false) };
}

/// Begin `work` there: for who does something else before the end, or outlives a panic in it.
pub fn begin<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> JoinHandle<R> {
    spawn_blocking(move || {
        IS_BESIDE.set(true);
        work()
    })
}

/// Do `work` there. A panic in it is the caller's.
pub async fn blocking<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> R {
    match begin(work).await {
        Ok(done) => done,
        Err(error) => match error.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            // The runtime ends, and its caller with it.
            Err(_) => std::future::pending().await,
        },
    }
}

/// The same for work that nobody waits for.
pub fn beside(work: impl FnOnce() + Send + 'static) {
    drop(begin(work));
}

/// Do `work` here, for a caller that cannot be async: the runtime's other work moves to another
/// thread first, where it has several.
pub fn in_place<R>(work: impl FnOnce() -> R) -> R {
    let marked = || {
        let was = IS_BESIDE.replace(true);
        let done = work();
        IS_BESIDE.set(was);
        done
    };
    match Handle::try_current() {
        Ok(theirs) if theirs.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(marked)
        }
        _ => marked(),
    }
}

/// Said by what holds its thread for longer than a moment. In a task of the runtime's, everything
/// else that goes on would stand still with it: a mistake, which every test that comes by finds.
#[track_caller]
pub fn holds_its_thread() {
    debug_assert!(
        IS_BESIDE.get() || tokio::task::try_id().is_none(),
        "this holds a thread that others need: do it in `model::pool::blocking`"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn what_holds_its_thread_is_refused_where_others_need_it() {
        blocking(holds_its_thread).await;
        std::thread::spawn(holds_its_thread).join().unwrap();
        in_place(holds_its_thread);
        let caught = tokio::spawn(async { holds_its_thread() }).await;
        assert!(caught.unwrap_err().is_panic());
    }
}
