//! The variables that commands run with.

use std::ffi::OsString;
use std::process::Command;

use super::{Jobs, Kind, locked, running};

impl Jobs {
    /// Have the commands after this one run with these variables too.
    pub fn add_variables(&self, added: Vec<(OsString, OsString)>) {
        *locked(&self.added) = added;
    }

    pub(super) fn set_variables(&self, command: &mut Command, kind: Kind) {
        if let Some(env) = self.env.get() {
            command.env_clear().envs(env.iter().cloned());
        }
        let added = locked(&self.added).clone();
        command.envs(added.iter().cloned());
        let path = added.iter().any(|(name, _)| name == "PATH");
        let known = if path { Some(&added) } else { self.env.get() };
        if let Some((folder, at)) = self.door.get()
            && let Some(path) = running::path_with(folder, known)
        {
            command.env("PATH", path).env(crate::native::z::VAR, at);
        }
        if kind == Kind::Screen {
            command.env("TERM", "xterm-256color");
            return;
        }
        // What an editor or a pager would wait for, nobody can type.
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("PAGER", "cat")
            .env("GIT_PAGER", "cat")
            .env("GIT_EDITOR", "true")
            .env("TERM", "dumb");
    }
}
