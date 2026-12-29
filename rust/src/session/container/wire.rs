//! What a worker in a container has done outside it, over the pipe between the two: a plan that only
//! its maker's program may use. That program runs none of the session's tools, so it can stand where
//! the login is, and the container needs neither. It is told what to say and nothing else can be
//! asked for.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::harness::plan::{Place, Wanted, command_for};
use crate::harness::program::{LastWords, Program};
use crate::model::lines;

/// Said first by a worker that runs: a container that ends without it did not start.
const RUNS: &str = "runs";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Up {
    Start {
        n: u64,
        session: String,
        wanted: Box<Wanted>,
    },
    Say {
        n: u64,
        line: String,
    },
    End {
        n: u64,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Down {
    Heard { n: u64, line: String },
    Gone { n: u64, words: String },
}

fn locked<T: ?Sized>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Say `what` to the other side. A line that cannot be written is for a side that is gone, which
/// its own end tells.
fn put(to: &UnboundedSender<String>, what: &impl Serialize) {
    if let Ok(line) = serde_json::to_string(what) {
        let _ = to.send(line);
    }
}

struct Heard {
    hear: UnboundedSender<String>,
    last_words: LastWords,
}

/// The worker's end.
pub struct Wire {
    up: UnboundedSender<String>,
    open: Arc<Mutex<HashMap<u64, Heard>>>,
    next: AtomicU64,
}

impl std::fmt::Debug for Wire {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Wire")
    }
}

static OUTSIDE: OnceLock<Arc<Wire>> = OnceLock::new();

/// This process's way out of its container, when it is in one.
#[must_use]
pub fn outside() -> Option<Arc<Wire>> {
    OUTSIDE.get().cloned()
}

/// This process's own ends of the pipe. Its other end is podman's, on a system that has these.
#[cfg(unix)]
pub fn ends() -> std::io::Result<(impl AsyncRead + Send, impl AsyncWrite + Send)> {
    use std::os::fd::AsFd as _;
    use tokio::net::unix::pipe::{Receiver, Sender};
    Ok((
        Receiver::from_owned_fd(std::io::stdin().as_fd().try_clone_to_owned()?)?,
        Sender::from_owned_fd(std::io::stdout().as_fd().try_clone_to_owned()?)?,
    ))
}

#[cfg(not(unix))]
pub fn ends() -> std::io::Result<(tokio::io::Empty, tokio::io::Empty)> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// This process is a session's worker in a container: say that it runs, and from here on what
/// comes in is the other side's.
pub async fn begin(
    from: impl AsyncRead + Unpin + Send + 'static,
    to: impl AsyncWrite + Unpin + Send + 'static,
) -> std::io::Result<()> {
    let _ = OUTSIDE.set(Arc::new(Wire::new(from, to).await?));
    Ok(())
}

impl Wire {
    async fn new(
        from: impl AsyncRead + Unpin + Send + 'static,
        mut to: impl AsyncWrite + Unpin + Send + 'static,
    ) -> std::io::Result<Self> {
        to.write_all(format!("{RUNS}\n").as_bytes()).await?;
        to.flush().await?;
        let (up, to_say) = unbounded_channel();
        tokio::spawn(lines::write(to_say, to));
        let open: Arc<Mutex<HashMap<u64, Heard>>> = Arc::default();
        let of = Arc::clone(&open);
        tokio::spawn(async move {
            lines::each(from, |line| {
                taken(&line, &of);
                true
            })
            .await;
            locked(&of).clear();
        });
        Ok(Self {
            up,
            open,
            next: AtomicU64::default(),
        })
    }

    /// Have the program started outside. One that cannot be is one that ends at once.
    pub fn start(&self, session: &str, wanted: &Wanted) -> Program {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let (hear, heard) = unbounded_channel();
        let last_words = LastWords::default();
        let one = Heard {
            hear,
            last_words: Arc::clone(&last_words),
        };
        locked(&self.open).insert(n, one);
        let start = Up::Start {
            n,
            session: session.to_owned(),
            wanted: Box::new(wanted.clone()),
        };
        put(&self.up, &start);
        let (say, mut to_say) = unbounded_channel();
        let up = self.up.clone();
        tokio::spawn(async move {
            while let Some(line) = to_say.recv().await {
                put(&up, &Up::Say { n, line });
            }
            put(&up, &Up::End { n });
        });
        Program::of(say, heard, last_words)
    }
}

/// What the other side said of a program.
fn taken(line: &str, open: &Mutex<HashMap<u64, Heard>>) {
    match serde_json::from_str(line) {
        Ok(Down::Heard { n, line }) => {
            if let Some(one) = locked(open).get(&n) {
                let _ = one.hear.send(line);
            }
        }
        Ok(Down::Gone { n, words }) => {
            // Its last words are there before its end is told.
            if let Some(one) = locked(open).remove(&n) {
                locked(&one.last_words).extend(words.lines().map(str::to_owned));
            }
        }
        Err(error) => tracing::warn!(%error, "a line from outside was not understood"),
    }
}

/// The other end: do what the worker asks for until it is gone. Whether it ran at all.
pub async fn serve(
    from: impl AsyncRead + Unpin,
    to: impl AsyncWrite + Unpin + Send + 'static,
    place: &Place,
) -> bool {
    let mut lines = BufReader::new(from).lines();
    if !matches!(lines.next_line().await, Ok(Some(line)) if line == RUNS) {
        return false;
    }
    let (down, to_say) = unbounded_channel();
    tokio::spawn(lines::write(to_say, to));
    let mut open = HashMap::new();
    while let Ok(Some(line)) = lines.next_line().await {
        match serde_json::from_str(&line) {
            Ok(Up::Start { n, session, wanted }) => match started(place, &session, &wanted).await {
                Ok(program) => {
                    open.insert(n, program.said_by(pass(n, down.clone())));
                }
                Err(words) => put(&down, &Down::Gone { n, words }),
            },
            Ok(Up::Say { n, line }) => {
                if let Some(say) = open.get(&n) {
                    let _ = say.send(line);
                }
            }
            Ok(Up::End { n }) => {
                open.remove(&n);
            }
            Err(error) => tracing::warn!(%error, "a line from the container was not understood"),
        }
    }
    true
}

async fn started(place: &Place, session: &str, wanted: &Wanted) -> Result<Program, String> {
    if !is_plain(session, wanted) {
        return Err("its names are not in order".to_owned());
    }
    let command = command_for(place, session, wanted).await?;
    Program::start(command).map_err(|error| error.to_string())
}

/// What becomes an argument out here must not read as an option there.
fn is_plain(session: &str, wanted: &Wanted) -> bool {
    let kept = wanted
        .from
        .iter()
        .flat_map(|kept| [&*kept.at, &*kept.session]);
    let effort = wanted.wish.effort.as_deref();
    let mut all = kept
        .chain(effort)
        .chain([session, &wanted.plan, &wanted.wish.tier]);
    all.all(|word| !word.is_empty() && !word.starts_with('-') && !word.contains(char::is_control))
}

/// What the program says goes in, and then its last words.
fn pass(n: u64, to: UnboundedSender<String>) -> impl FnMut(Result<String, String>) + Send {
    move |said| match said {
        Ok(line) => put(&to, &Down::Heard { n, line }),
        Err(words) => put(&to, &Down::Gone { n, words }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::drive::Wish;
    use crate::session::event::Kept;

    fn wanted(plan: &str) -> Wanted {
        Wanted {
            plan: plan.to_owned(),
            wish: Wish {
                tier: "T2".to_owned(),
                effort: None,
            },
            system: "[]".to_owned(),
            tools: "[]".to_owned(),
            from: None,
            why: None,
            agent: None,
            searches: false,
            stays: false,
        }
    }

    #[test]
    fn a_word_from_inside_never_reads_as_an_option() {
        assert!(is_plain("u-1", &wanted("work")));
        assert!(!is_plain("--settings", &wanted("work")));
        assert!(!is_plain("u-1", &wanted("-p")));
        let kept = Kept {
            by: "work".to_owned(),
            session: "u-1".to_owned(),
            at: "--allowedTools".to_owned(),
        };
        let from = Wanted {
            from: Some(kept),
            ..wanted("work")
        };
        assert!(!is_plain("u-1", &from));
    }

    /// The two ends over two pipes, with a shell script as the program.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_program_outside_is_spoken_to_as_one_here() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("cdeck");
        std::fs::write(
            &program,
            "#!/bin/sh\nread a; echo \"heard $a\"; echo why >&2; read b || exit 0\necho no\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = Arc::new(crate::native::tools::shell::ShellEnv::new());
        env.set(std::env::vars_os().collect()).unwrap();
        let place = Place {
            cdeck: program,
            env,
            cwd: dir.path().to_owned(),
            folder: dir.path().to_owned(),
            id: "s1".into(),
            home: crate::model::paths::Home::at(dir.path()),
        };
        let (from_in, to_out) = tokio::io::simplex(1024);
        let (from_out, to_in) = tokio::io::simplex(1024);
        let other = tokio::spawn(async move { serve(from_in, to_in, &place).await });
        let wire = Wire::new(from_out, to_out).await.unwrap();
        let mut started = wire.start("u-1", &wanted("work"));
        started.say(&serde_json::json!("hello"));
        assert_eq!(started.heard.recv().await.unwrap(), "heard \"hello\"");
        let mut refused = wire.start("--x", &wanted("work"));
        assert_eq!(refused.heard.recv().await, None);
        assert_eq!(refused.last_words(), "its names are not in order");
        drop((started, refused, wire));
        let ran = tokio::time::timeout(std::time::Duration::from_secs(10), other);
        assert!(ran.await.unwrap().unwrap(), "both ends close");
    }
}
