//! The launch area's shim calls, made through its API so there is one
//! implementation of what the shims are and where they live.

use serde_json::Value;
use zclaude_core::api::{ApiError, Call, Ctx};

fn call(ctx: &Ctx<'_>, method: &str) -> Option<Result<Value, ApiError>> {
    zclaude_launch::api(ctx, &Call::new(method, "setup/shims", Value::Null))
}

/// Where the shims stand (`GET setup/shims`): null while the launch area does not answer.
pub(crate) fn status(ctx: &Ctx<'_>) -> Value {
    call(ctx, "GET").and_then(Result::ok).unwrap_or(Value::Null)
}

/// Write the shims (what `zclaude on` puts back).
pub(crate) fn install(ctx: &Ctx<'_>) -> Result<Value, ApiError> {
    call(ctx, "POST").unwrap_or(Ok(Value::Null))
}

/// Remove the shims, the PATH line and the editors' wrapper setting; the reply names the rc files touched.
pub(crate) fn uninstall(ctx: &Ctx<'_>) -> Result<Value, ApiError> {
    call(ctx, "DELETE").unwrap_or(Ok(Value::Null))
}
