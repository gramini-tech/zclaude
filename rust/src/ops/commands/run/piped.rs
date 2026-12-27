//! What is piped into the command.

use std::time::Duration;

/// All that is piped in. `None`: whoever started this left the pipe open and sent nothing for
/// `patience`, as schedulers and editors do; without one it is waited for.
pub(super) fn piped(
    mut from: impl std::io::Read + Send + 'static,
    patience: Option<Duration>,
) -> std::io::Result<Option<String>> {
    let (say, hear) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut all = vec![0; 1];
        let read = from.read(&mut all).and_then(|n| {
            all.truncate(n);
            let _ = say.send(None);
            if n > 0 {
                from.read_to_end(&mut all)?;
            }
            Ok(all)
        });
        let _ = say.send(Some(read));
    });
    let first = match patience {
        Some(patience) => match hear.recv_timeout(patience) {
            Ok(first) => first,
            Err(_) => return Ok(None),
        },
        None => None,
    };
    let read = first.or_else(|| hear.iter().flatten().next());
    let bytes = read.unwrap_or_else(|| Err(std::io::Error::other("the input was not read")))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| std::io::Error::other("what was piped in is not text"))
}
