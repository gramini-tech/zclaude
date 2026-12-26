//! What a worker in a container has done outside it, over the pipe between the two: a plan that only
//! its maker's program may use. That program runs none of the session's tools, so it can stand where
//! the login is, and the container needs neither. It is told what to say and nothing else can be
//! asked for.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::harness::plan::{Place, Wanted, command_for};
use crate::harness::program::{LastWords, Program};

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

/// A line that cannot be written is for a side that is gone, which its own end tells.
fn put(to: &Mutex<dyn Write + Send>, what: &impl Serialize) {
    if let Ok(mut line) = serde_json::to_string(what) {
        line.push('\n');
        let mut to = locked(to);
        let _ = to.write_all(line.as_bytes()).and_then(|()| to.flush());
    }
}

struct Heard {
    hear: UnboundedSender<String>,
    last_words: LastWords,
}

/// The worker's end.
pub struct Wire {
    up: Arc<Mutex<dyn Write + Send>>,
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

/// This process is a session's worker in a container: say that it runs, and from here on what
/// comes in is the other side's.
pub fn begin() {
    let wire = Wire::new(std::io::stdin(), std::io::stdout());
    let _ = OUTSIDE.set(Arc::new(wire));
}

impl Wire {
    fn new(from: impl Read + Send + 'static, mut to: impl Write + Send + 'static) -> Self {
        let _ = writeln!(to, "{RUNS}").and_then(|()| to.flush());
        let open: Arc<Mutex<HashMap<u64, Heard>>> = Arc::default();
        let of = Arc::clone(&open);
        std::thread::spawn(move || {
            for line in BufReader::new(from).lines().map_while(Result::ok) {
                match serde_json::from_str(&line) {
                    Ok(Down::Heard { n, line }) => {
                        if let Some(one) = locked(&of).get(&n) {
                            let _ = one.hear.send(line);
                        }
                    }
                    Ok(Down::Gone { n, words }) => {
                        // Its last words are there before its end is told.
                        if let Some(one) = locked(&of).remove(&n) {
                            locked(&one.last_words).extend(words.lines().map(str::to_owned));
                        }
                    }
                    Err(error) => tracing::warn!(%error, "a line from outside was not understood"),
                }
            }
            locked(&of).clear();
        });
        Self {
            up: Arc::new(Mutex::new(to)),
            open,
            next: AtomicU64::default(),
        }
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
        let (say, to_say) = std::sync::mpsc::channel::<String>();
        let up = Arc::clone(&self.up);
        std::thread::spawn(move || {
            for line in to_say {
                put(&up, &Up::Say { n, line });
            }
            put(&up, &Up::End { n });
        });
        Program::of(say, heard, last_words)
    }
}

/// The other end: do what the worker asks for until it is gone. Whether it ran at all.
pub fn serve(from: impl Read, to: impl Write + Send + 'static, place: &Place) -> bool {
    let to: Arc<Mutex<dyn Write + Send>> = Arc::new(Mutex::new(to));
    let mut lines = BufReader::new(from).lines().map_while(Result::ok);
    if lines.next().as_deref() != Some(RUNS) {
        return false;
    }
    let mut open = HashMap::new();
    for line in lines {
        match serde_json::from_str(&line) {
            Ok(Up::Start { n, session, wanted }) => {
                let started = if is_plain(&session, &wanted) {
                    command_for(place, &session, &wanted)
                } else {
                    Err("its names are not in order".to_owned())
                };
                let started = started.and_then(|mut command| {
                    Program::start(&mut command).map_err(|error| error.to_string())
                });
                match started {
                    Ok(program) => {
                        open.insert(n, program.said_by(pass(n, Arc::clone(&to))));
                    }
                    Err(words) => put(&to, &Down::Gone { n, words }),
                }
            }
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
fn pass(n: u64, to: Arc<Mutex<dyn Write + Send>>) -> impl FnMut(Result<String, String>) + Send {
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
        let (from_in, to_out) = std::io::pipe().unwrap();
        let (from_out, to_in) = std::io::pipe().unwrap();
        let other = std::thread::spawn(move || serve(from_in, to_in, &place));
        let wire = Wire::new(from_out, to_out);
        let mut started = wire.start("u-1", &wanted("work"));
        started.say(&serde_json::json!("hello"));
        assert_eq!(started.heard.recv().await.unwrap(), "heard \"hello\"");
        let mut refused = wire.start("--x", &wanted("work"));
        assert_eq!(refused.heard.recv().await, None);
        assert_eq!(refused.last_words(), "its names are not in order");
        drop((started, refused, wire));
        let ran = tokio::task::spawn_blocking(move || other.join().unwrap());
        let ran = tokio::time::timeout(std::time::Duration::from_secs(10), ran);
        assert!(ran.await.unwrap().unwrap(), "both ends close");
    }
}
