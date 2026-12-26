//! How the daemon is told to end.

/// The request to end the daemon that is not Ctrl-C: SIGTERM (what `launchctl` and
/// `systemctl stop` send), or on Windows the console's break and close events.
pub struct Terminate {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(windows)]
    brk: tokio::signal::windows::CtrlBreak,
    #[cfg(windows)]
    close: tokio::signal::windows::CtrlClose,
}

impl Terminate {
    #[cfg(unix)]
    pub fn new() -> std::io::Result<Self> {
        let term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        Ok(Self { term })
    }

    #[cfg(windows)]
    pub fn new() -> std::io::Result<Self> {
        Ok(Self {
            brk: tokio::signal::windows::ctrl_break()?,
            close: tokio::signal::windows::ctrl_close()?,
        })
    }

    #[cfg(unix)]
    pub async fn recv(&mut self) {
        self.term.recv().await;
    }

    #[cfg(windows)]
    pub async fn recv(&mut self) {
        tokio::select! {
            _ = self.brk.recv() => {}
            _ = self.close.recv() => {}
        }
    }
}
