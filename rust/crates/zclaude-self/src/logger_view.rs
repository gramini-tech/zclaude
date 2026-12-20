//! Reading a run log for `self log`.

use std::path::Path;

use serde_json::Value;
use zclaude_core::cli::CliError;

pub fn read(path: &Path) -> Result<Vec<Value>, CliError> {
    zclaude_core::logger::read_log(path)
        .map_err(|e| CliError::internal(format!("cannot read {}: {e}", path.display())))
}
