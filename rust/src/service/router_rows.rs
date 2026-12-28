//! The rows of `cdeck router status` about the router's process and its machine.

use serde_json::Value;

use crate::model::cli::{Stream, Style, paint};
use crate::model::view::Row;

fn grey(text: &str) -> String {
    paint(text, Style::Grey, Stream::Stdout)
}

pub(crate) fn machine_rows(status: &Value) -> [Row; 2] {
    [process_row(status), clock_row(status)]
}

fn process_row(status: &Value) -> Row {
    let Some(running) = status.get("running").filter(|r| !r.is_null()) else {
        return Row::new(
            "process",
            grey("not running; `cdeck setup services` installs and starts it"),
            None,
        );
    };
    let port = running.get("port").and_then(Value::as_u64).unwrap_or(0);
    if running.get("live") == Some(&Value::Bool(true)) {
        let pid = running.get("pid").and_then(Value::as_u64).unwrap_or(0);
        let served = running
            .pointer("/health/served")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return Row::new(
            "process",
            format!(
                "http://127.0.0.1:{port} {}",
                grey(&format!("· pid {pid} · {served} served"))
            ),
            None,
        );
    }
    Row::new(
        "process",
        paint(
            &format!("recorded at http://127.0.0.1:{port} but not answering"),
            Style::Red,
            Stream::Stdout,
        ),
        None,
    )
}

fn clock_row(status: &Value) -> Row {
    let says = status.pointer("/clock/says").and_then(Value::as_str);
    let says = says.unwrap_or_default();
    let is_well = status.pointer("/clock/is_well") == Some(&Value::Bool(true));
    let says = if is_well { grey(says) } else { says.to_owned() };
    Row::new("clock", says, None)
}
