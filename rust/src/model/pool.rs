//! Work that holds its thread for a moment: reading the disk, computing. An async caller has it done
//! beside the runtime, on the pool that `tokio::fs` uses too, as no system here reads files any other
//! way. Whatever waits, for a program, the network or a person, is awaited and never put here.

/// Do `work` there. A panic in it is the caller's.
pub async fn blocking<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> R {
    match tokio::task::spawn_blocking(work).await {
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
    drop(tokio::task::spawn_blocking(work));
}
