//! Lines over a pipe, one way at a time: how every program that is spoken to is read and written.

use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::sync::mpsc::UnboundedReceiver;

/// Give each line of `from` to `to`, until there is none or `to` wants no more.
pub async fn each(from: impl AsyncRead + Unpin, mut to: impl FnMut(String) -> bool) {
    let mut lines = BufReader::new(from).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if !to(line) {
            return;
        }
    }
}

/// Write what comes as lines, until nobody has more to say or nobody reads. Whoever says something
/// is not held up by one that is slow to read.
pub async fn write(mut from: UnboundedReceiver<String>, mut to: impl AsyncWrite + Unpin) {
    while let Some(mut line) = from.recv().await {
        line.push('\n');
        if to.write_all(line.as_bytes()).await.is_err() || to.flush().await.is_err() {
            return;
        }
    }
    // Its reader learns that this was all.
    let _ = to.shutdown().await;
}
