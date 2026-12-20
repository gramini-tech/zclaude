//! The launch table (`launch.env`, `launch.cmd`) the `claude` shims source.
//! It is generated whole from the registry, accounts, route table and router
//! state; any change to those deletes it, and the next launch rebuilds it
//! (absent is always safe: the shim takes its slow path).

use std::io;

use crate::model::paths::Home;

/// Delete both forms of the launch table, as Node's `invalidateLaunchTable` does.
pub fn invalidate_launch_table(home: &Home) -> io::Result<()> {
    for name in ["launch.env", "launch.cmd"] {
        match std::fs::remove_file(home.root().join(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}
