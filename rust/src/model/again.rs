//! Trying something again and again.

use std::time::Duration;

use tokio::time::sleep;

/// Try until there is nothing left to try (`None`): `soon` after a try that did something, and ever
/// more rarely, down to `seldom`, while none does.
pub async fn again<T: Future<Output = Option<bool>> + Send>(
    soon: Duration,
    seldom: Duration,
    mut tries: impl FnMut() -> T + Send,
) {
    let mut pause = soon;
    while let Some(did) = tries().await {
        pause = if did { soon } else { (pause * 2).min(seldom) };
        sleep(pause).await;
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::Instant;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn what_does_nothing_is_tried_ever_more_rarely() {
        let (soon, seldom) = (Duration::from_secs(1), Duration::from_secs(5));
        let start = Instant::now();
        let (mut tried, mut answers) = (Vec::new(), [false, false, false, true, false].into_iter());
        let asks = || {
            tried.push(start.elapsed().as_secs());
            std::future::ready(answers.next())
        };
        again(soon, seldom, asks).await;
        assert_eq!(tried, [0, 2, 6, 11, 12, 14]);
    }
}
