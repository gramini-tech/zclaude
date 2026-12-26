//! 06.10: only processes that this session started are signalled. Whose a process is, the system
//! says: it descends from the session's worker, or it has the environment that the session gives its
//! commands, which it keeps when what started it is gone.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::{Held, words};
use crate::model::proc;
use crate::native::command::parts;
use crate::native::opinion::Work;

/// How long the system may take to list its processes.
const LIMIT: Duration = Duration::from_secs(3);
/// Flags of `pkill` that have a value.
const VALUED: [&str; 9] = ["-F", "-G", "-P", "-U", "-g", "-s", "-t", "-u", "-j"];

/// What a command signals that this session did not start, or that nobody can tell.
pub(super) fn signals(work: &Work<'_>, command: &str) -> Option<Held> {
    let mut all = None;
    for part in parts(command) {
        let words = words(&part);
        let Some((program, args)) = words.split_first() else {
            continue;
        };
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let targets = match program.as_str() {
            "pkill" if of_its_own_child(command, &args) => continue,
            "pkill" | "killall" => named(program, &args),
            "kill" => Some(numbered(work, &args)),
            _ => continue,
        };
        let Some(targets) = targets else {
            return Some(held(program));
        };
        if targets.is_empty() {
            continue;
        }
        let Some(all) = all.get_or_insert_with(Processes::now) else {
            return Some(held(&format!("{program} {}", args.join(" "))));
        };
        let mark = work.piles.session().map(|s| s.join("bin"));
        if let Some(other) = all.not_ours(&targets, std::process::id(), mark.as_deref()) {
            return Some(held(&format!("{program} on {other}")));
        }
    }
    None
}

fn held(what: &str) -> Held {
    Held::ask(
        "06.10",
        format!(
            "{what} may stop a process that this session did not start; its own it stops by number (`shell` with `job` and `stop`)"
        ),
    )
}

/// The processes that `pkill` or `killall` would signal; `None` when that cannot be told.
fn named(program: &str, args: &[&str]) -> Option<Vec<u32>> {
    let mut args = args.iter().take_while(|a| !is_redirect(a)).peekable();
    let mut flags: Vec<&str> = if program == "killall" {
        vec!["-x"]
    } else {
        vec![]
    };
    while let Some(flag) = args.next_if(|a| a.starts_with('-')) {
        if *flag == "--signal" || (*flag == "-s" && program == "killall") {
            args.next();
        } else if is_signal(flag) || flag.starts_with("--signal=") {
        } else if program == "killall" {
            return None;
        } else {
            flags.push(flag);
            if VALUED.contains(flag) {
                flags.push(args.next()?);
            }
        }
    }
    let names: Vec<&str> = args.copied().collect();
    if names.iter().chain(&flags).any(|w| expands(w)) {
        return None;
    }
    // A name in quotes is one name, and `killall` takes several.
    let names = match program {
        "killall" => names.iter().map(|n| (*n).to_owned()).collect(),
        _ if names.is_empty() => vec![],
        _ => vec![names.join(" ")],
    };
    if names.is_empty() {
        return None;
    }
    let mut found = vec![];
    for name in names {
        let mut ask = Command::new("pgrep");
        ask.args(&flags).arg("--").arg(name);
        let said = proc::run(&mut ask, None, LIMIT).ok()?;
        // 1: there is none.
        if !matches!(said.code, Some(0 | 1)) {
            return None;
        }
        found.extend(
            said.stdout
                .lines()
                .filter_map(|l| l.trim().parse::<u32>().ok()),
        );
    }
    Some(found)
}

/// `pkill -P $NAME` where the command itself has set `NAME=$!`: the children of what it started.
fn of_its_own_child(command: &str, args: &[&str]) -> bool {
    let parent = args.iter().skip_while(|a| **a != "-P").nth(1);
    let name = parent.map(|p| p.trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '_')));
    let mut words = command.split(|c: char| c.is_whitespace() || ";&|()".contains(c));
    let is_kept = |name: &str| words.any(|w| w.strip_prefix(name) == Some("=$!"));
    parent.is_some_and(|p| p.starts_with('$')) && name.is_some_and(is_kept)
}

/// Whether the shell puts something else in this word's place. A `$` with no name or bracket after it
/// stands for itself: in a pattern it is the end of the line.
fn expands(word: &str) -> bool {
    let after = |(at, _)| word.get(at + 1..).and_then(|rest| rest.chars().next());
    word.contains('`')
        || word
            .match_indices('$')
            .filter_map(after)
            .any(|c| c.is_ascii_alphanumeric() || "_{([@*#?!$-".contains(c))
}

/// The numbers that `kill` is given, but those that a command of this session printed as it started
/// something.
fn numbered(work: &Work<'_>, args: &[&str]) -> Vec<u32> {
    let started = started(work);
    let mut args = args.iter().take_while(|a| !is_redirect(a)).peekable();
    // One signal; a second word with a dash is a group, which has the number of its leader.
    if let Some(flag) = args.next_if(|a| a.starts_with('-') && **a != "--")
        && matches!(*flag, "-s" | "-n" | "--signal")
    {
        args.next();
    }
    args.map(|a| a.trim_start_matches('-'))
        .filter(|a| !started.iter().any(|s| s == a))
        .filter_map(|a| a.parse().ok())
        .collect()
}

fn is_redirect(word: &str) -> bool {
    word.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&')
        .starts_with(['>', '<'])
}

/// `-9`, `-TERM`; the flags of `pkill` have one letter.
fn is_signal(flag: &str) -> bool {
    let name = flag.trim_start_matches('-');
    let is_name = name.len() > 1
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    is_name || (!name.is_empty() && name.chars().all(|c| c.is_ascii_digit()))
}

/// The process numbers that commands printed as they started something.
fn started(work: &Work<'_>) -> Vec<String> {
    let commands = work.steps().iter().filter(|s| {
        s.name == "shell"
            && s.command()
                .is_some_and(|c| c.contains("$!") || c.contains("$$"))
    });
    commands
        .flat_map(|s| {
            let said = s.said();
            let numbers = said.split(|c: char| !c.is_ascii_digit());
            let numbers = numbers.filter(|w| w.len() >= 2).map(str::to_owned);
            numbers.collect::<Vec<_>>()
        })
        .collect()
}

/// What runs now: number, parent, and the command with its environment where the system shows it.
/// Not what has ended and waits to be collected: no signal changes that.
struct Processes(Vec<(u32, u32, String)>);

impl Processes {
    fn now() -> Option<Self> {
        let mut ask = Command::new("ps");
        ask.args(["axeww", "-o", "pid=,ppid=,stat=,command="]);
        let all = Self::read(&String::from_utf8_lossy(
            &proc::output(&mut ask, LIMIT).ok()??,
        ));
        (!all.0.is_empty()).then_some(all)
    }

    fn read(said: &str) -> Self {
        let row = |line: &str| {
            let (pid, rest) = line.trim_start().split_once(' ')?;
            let (parent, rest) = rest.trim_start().split_once(' ')?;
            let (state, command) = rest.trim_start().split_once(' ')?;
            let row = (pid.parse().ok()?, parent.parse().ok()?, command.to_owned());
            (!state.starts_with('Z')).then_some(row)
        };
        Self(said.lines().filter_map(row).collect())
    }

    fn of(&self, pid: u32) -> Option<&(u32, u32, String)> {
        self.0.iter().find(|(number, _, _)| *number == pid)
    }

    /// The first that runs and is not of the session of the worker `me`, whose commands have the
    /// folder `mark` on their PATH. Its environment holds secrets, so only its program is named.
    fn not_ours(&self, targets: &[u32], me: u32, mark: Option<&Path>) -> Option<String> {
        let mut running = targets.iter().filter_map(|pid| self.of(*pid));
        let (pid, _, command) = running.find(|(pid, _, command)| {
            *pid == me || !(self.descends(*pid, me) || has(command, mark))
        })?;
        let program = command.split_whitespace().next().unwrap_or_default();
        let program = program.rsplit('/').next().unwrap_or_default();
        Some(format!("{pid} (`{program}`)"))
    }

    fn descends(&self, pid: u32, from: u32) -> bool {
        let mut at = pid;
        // A table that was read while it changed could hold a ring.
        for _ in 0..self.0.len() {
            match self.of(at) {
                Some((_, parent, _)) if *parent == from => return true,
                Some((_, parent, _)) if *parent > 1 => at = *parent,
                _ => return false,
            }
        }
        false
    }
}

fn has(command: &str, mark: Option<&Path>) -> bool {
    let environment = command.split_once(" PATH=").map(|(_, rest)| rest);
    let mark = mark.map(|m| m.to_string_lossy().into_owned());
    environment
        .zip(mark)
        .is_some_and(|(environment, mark)| environment.contains(&mark))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::opinion::testkit::Log;

    #[test]
    fn only_what_this_session_started_is_signalled() {
        let mut log = Log::new();
        log.shell("sleep 60 & echo $!", 0, "4242");
        log.shell("echo 77", 0, "77");
        assert_eq!(started(&log.work()), ["4242"]);
        for breach in [
            "pkill $NAME",
            "pkill -f \"serve ${PORT}\"",
            "pkill -f \"$(cat name)$\"",
            "killall -u me",
            "pkill",
            "pkill -P $NP",
            "NP=$!; pkill -P $NPX",
            "NP=$!; pkill -f $NP",
            "NP=17; pkill -P $NP",
            "kill 1",
            "ls && kill -9 4242 1",
            "kill -9 -1",
        ] {
            let held = signals(&log.work(), breach).map(|h| (h.rule, h.may_ask));
            assert_eq!(held, Some(("06.10", true)), "{breach}");
        }
        for lawful in [
            "kill 4242",
            "kill -s TERM 4242",
            "kill %1",
            "kill $PID",
            "echo pkill",
            "(npx next dev) & NP=$!; sleep 5; kill $NP; pkill -P $NP; ls",
            "npx next dev & NP=$!\npkill -TERM -P \"${NP}\"",
        ] {
            assert_eq!(signals(&log.work(), lawful), None, "{lawful}");
        }
    }

    /// A program that ends with the test, however that ends.
    #[cfg(unix)]
    struct Own(std::process::Child);
    #[cfg(unix)]
    impl Drop for Own {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(unix)]
    #[test]
    fn its_own_processes_are_stopped_by_name_and_by_number_without_a_word() {
        let log = Log::new();
        let child = Own(Command::new("sleep").arg("86017").spawn().unwrap());
        for lawful in [
            format!("kill {}", child.0.id()),
            format!("kill -9 -{}", child.0.id()),
            "pkill -f \"sleep 86017\" 2>/dev/null; sleep 1".to_owned(),
            "pkill -9 -f 'sleep 86017'".to_owned(),
            "pkill -f 'sleep 8601[7]$'".to_owned(),
            "pkill --signal TERM -f 'sleep 86017'".to_owned(),
            // It is not there, so nothing is stopped.
            "pkill -x no-such-program".to_owned(),
            "killall -9 no-such-program".to_owned(),
        ] {
            assert_eq!(signals(&log.work(), &lawful), None, "{lawful}");
        }
    }

    #[test]
    fn a_process_is_the_sessions_by_descent_or_by_its_environment() {
        let all = Processes::read(
            "    1     0 Ss   /sbin/init\n  50     1 S    cdeck session s\n  60    50 S    bash -c x\n   70    60 Sl+  node a.js\n\
             80     1 S node b.js HOME=/h PATH=/v/bin:/s/bin:/usr/bin KEY=secret\n   90     1 R /usr/bin/node c.js PATH=/usr/bin KEY=secret\n\
             91     1 S tail -f /s/bin PATH=/usr/bin\n   92     1 Zl [next-server (v] <defunct>\n",
        );
        let other = |pid: u32| all.not_ours(&[pid], 50, Some(Path::new("/s/bin")));
        for ours in [60, 70, 80] {
            assert_eq!(other(ours), None, "{ours}");
        }
        assert_eq!(other(90).as_deref(), Some("90 (`node`)"), "no secret");
        assert_eq!(other(91).as_deref(), Some("91 (`tail`)"));
        assert_eq!(other(50).as_deref(), Some("50 (`cdeck`)"), "the worker");
        assert_eq!(other(4), None, "it does not run");
        assert_eq!(other(92), None, "it has ended, and only its number is left");
        assert!(all.not_ours(&[60, 90], 50, None).is_some());
    }
}
