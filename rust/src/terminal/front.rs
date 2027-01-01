//! The programs in a terminal: the one in front by its name, and the end of all of them.

use std::sync::Mutex;

use portable_pty::MasterPty;

use super::locked;
use crate::native::keep::pty::size as of_size;

/// The programs that run in one terminal.
pub(super) struct Front {
    master: Mutex<Box<dyn MasterPty + Send>>,
    /// The process that leads them all.
    leader: u32,
}

impl Front {
    pub(super) fn of(master: Box<dyn MasterPty + Send>, leader: u32) -> Self {
        Self {
            master: Mutex::new(master),
            leader,
        }
    }

    /// Tell them that the terminal has another size.
    pub(super) fn has_size(&self, cols: u16, rows: u16) {
        // One that has ended has no size.
        let _ = locked(&self.master).resize(of_size(cols, rows));
    }

    /// The process in front.
    pub(super) fn pid(&self) -> Option<u32> {
        here::in_front(&**locked(&self.master))
    }

    /// End them all; what goes on all the same.
    pub(super) async fn ends(&self) -> Vec<String> {
        let tty = here::tty_of(&**locked(&self.master));
        here::end_all(&tty, self.leader).await
    }
}

pub(super) use here::name_of;

#[cfg(unix)]
mod here {
    use std::process::Command;
    use std::time::Duration;

    use nix::errno::Errno;
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    use portable_pty::MasterPty;
    use tokio::time::{Instant, sleep};

    use crate::model::proc::awaited;

    const ASK: Duration = Duration::from_secs(5);
    /// How long what is asked to end may take before it is made to.
    const GRACE: Duration = Duration::from_secs(2);
    const LOOK: Duration = Duration::from_millis(50);

    pub(super) fn tty_of(master: &(dyn MasterPty + Send)) -> String {
        let name = master.tty_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    pub(super) fn in_front(master: &(dyn MasterPty + Send)) -> Option<u32> {
        master.process_group_leader()?.try_into().ok()
    }

    async fn asked(args: &[&str]) -> String {
        let mut ps = Command::new("/bin/ps");
        ps.args(args);
        let ran = awaited(ps, None, ASK).await;
        ran.map(|ran| ran.stdout).unwrap_or_default()
    }

    /// The name of a program without the folder that it lies in.
    fn named(program: &str) -> &str {
        program.trim().rsplit('/').next().unwrap_or_default()
    }

    /// The processes in the terminal called `name`, from what `ps` says of all.
    pub(super) fn of_terminal(all: &str, name: &str) -> Vec<(i32, String)> {
        let rows = all.lines().filter_map(|row| {
            let (pid, rest) = row.trim_start().split_once(char::is_whitespace)?;
            let (at, program) = rest.trim_start().split_once(char::is_whitespace)?;
            (at == name).then(|| Some((pid.parse().ok()?, named(program).to_owned())))?
        });
        rows.collect()
    }

    /// Whether it still runs, as this user's or as another's.
    fn lives(pid: i32) -> bool {
        matches!(kill(Pid::from_raw(pid), None), Ok(()) | Err(Errno::EPERM))
    }

    /// Give `signals` to those that live, and a moment to end.
    async fn end(all: &[(i32, String)], signals: &[Signal]) {
        for (pid, _) in all.iter().filter(|(pid, _)| lives(*pid)) {
            for signal in signals {
                let _ = kill(Pid::from_raw(*pid), *signal);
            }
        }
        let until = Instant::now() + GRACE;
        while all.iter().any(|(pid, _)| lives(*pid)) && Instant::now() < until {
            sleep(LOOK).await;
        }
    }

    /// End all that runs in the terminal at `tty`; what goes on all the same, which is what runs as
    /// somebody else.
    pub(super) async fn end_all(tty: &str, _: u32) -> Vec<String> {
        let name = tty.strip_prefix("/dev/").unwrap_or(tty);
        let all = asked(&["-A", "-o", "pid=", "-o", "tty=", "-o", "comm="]).await;
        let there = of_terminal(&all, name);
        end(&there, &[Signal::SIGHUP, Signal::SIGCONT]).await;
        end(&there, &[Signal::SIGKILL]).await;
        let still = there.into_iter().filter(|(pid, _)| lives(*pid));
        still.map(|(pid, name)| format!("{name} ({pid})")).collect()
    }

    /// What the process `pid` runs.
    pub(in crate::terminal) async fn name_of(pid: u32) -> String {
        let all = asked(&["-o", "comm=", "-p", &pid.to_string()]).await;
        named(&all).to_owned()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_programs_of_a_terminal_are_found_by_its_name() {
            let all = "  101 ttys001  -zsh\n  102 ttys010  /usr/bin/vim\n 7 ?? /sbin/launchd\n  \
                       103 ttys001  /opt/some tool\n";
            let there = of_terminal(all, "ttys001");
            let wanted = [(101, "-zsh".to_owned()), (103, "some tool".to_owned())];
            assert_eq!(there, wanted);
        }
    }
}

#[cfg(windows)]
mod here {
    use std::time::Duration;

    use portable_pty::MasterPty;

    use crate::model::pool::blocking;
    use crate::native::keep::group::end;

    pub(super) fn tty_of(_: &(dyn MasterPty + Send)) -> String {
        String::new()
    }

    pub(super) fn in_front(_: &(dyn MasterPty + Send)) -> Option<u32> {
        None
    }

    /// End all that the process `leader` started.
    pub(super) async fn end_all(_: &str, leader: u32) -> Vec<String> {
        blocking(move || end(leader, Duration::ZERO)).await;
        Vec::new()
    }

    /// Nobody asks: there is no telling here what runs in front.
    pub(in crate::terminal) async fn name_of(_: u32) -> String {
        std::future::ready(String::new()).await
    }
}
