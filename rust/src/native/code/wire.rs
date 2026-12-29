//! Messages with their length before them, one way at a time: how language servers speak.

use serde_json::Value;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite,
    AsyncWriteExt as _, BufReader,
};
use tokio::sync::mpsc::UnboundedReceiver;

/// A longer message is no answer to anything that is asked here.
const LONGEST: usize = 64 * 1024 * 1024;

/// Give each message of `from` to `to`, until there is none or one cannot be read.
pub async fn each(from: impl AsyncRead + Unpin, mut to: impl FnMut(Value)) {
    let mut from = BufReader::new(from);
    while let Some(length) = length(&mut from).await {
        let mut body = vec![0; length];
        if from.read_exact(&mut body).await.is_err() {
            return;
        }
        if let Ok(message) = serde_json::from_slice(&body) {
            to(message);
        }
    }
}

/// The length that the head of the next message says.
async fn length(from: &mut (impl AsyncBufRead + Unpin)) -> Option<usize> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if from.read_line(&mut line).await.unwrap_or(0) == 0 {
            return None;
        }
        let Some((name, value)) = line.split_once(':') else {
            if line.trim().is_empty() && length.is_some() {
                return length.filter(|length| *length <= LONGEST);
            }
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().ok();
        }
    }
}

/// Write what comes, until nobody has more to say or nobody reads.
pub async fn write(mut from: UnboundedReceiver<Value>, mut to: impl AsyncWrite + Unpin) {
    while let Some(message) = from.recv().await {
        let body = message.to_string();
        let whole = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        if to.write_all(whole.as_bytes()).await.is_err() || to.flush().await.is_err() {
            return;
        }
    }
    let _ = to.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn messages_arrive_as_they_were_sent_whatever_stands_between_them() {
        let (say, to_say) = tokio::sync::mpsc::unbounded_channel();
        say.send(json!({ "a": "é" })).unwrap();
        say.send(json!([1])).unwrap();
        drop(say);
        let mut sent = Vec::new();
        write(to_say, &mut sent).await;
        // Some programs greet on the same stream, and some say what their text is.
        let mut whole = b"hello\n\ncontent-length: 2\r\nContent-Type: x\r\n\r\n{}".to_vec();
        whole.append(&mut sent);
        let mut heard = Vec::new();
        each(&whole[..], |message| heard.push(message)).await;
        assert_eq!(heard, [json!({}), json!({ "a": "é" }), json!([1])]);
        heard.clear();
        each(&b"Content-Length: 9\r\n\r\n{}"[..], |m| heard.push(m)).await;
        assert!(heard.is_empty(), "it ended in the middle of a message");
    }
}
