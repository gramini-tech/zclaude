//! `zclaude account lock <name> [--for 30m] [--why text]` and `account unlock <name>`: take an
//! account out of the router's contention while it is used elsewhere (web, Claude desktop),
//! so its usage is not spent behind your back. The same two calls the console and the editor make.

use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use serde_json::{Value, json};

use crate::accounts::client;

/// `30m`, `2h`, `1d`, `1w` (or `45s`) as milliseconds. A bare number is minutes.
pub fn parse_span(text: &str) -> Result<u64, CliError> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, unit) = text.split_at(split);
    let unit_ms: u64 = match unit.trim().to_lowercase().as_str() {
        "s" => 1_000,
        "" | "m" | "min" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        "w" => 604_800_000,
        _ => 0,
    };
    digits
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && unit_ms > 0)
        .and_then(|n| n.checked_mul(unit_ms))
        .ok_or_else(|| {
            CliError::usage(format!("--for does not accept \"{text}\"."))
                .with_hint("Use a length like 30m, 2h or 1d.")
        })
}

/// `zclaude account lock <name> [--for <length>] [--why <text>] [--json]`.
pub fn lock(parsed: &Parsed, env: &Env) -> Outcome {
    let name = parsed.arg(1).unwrap_or_default();
    let for_ms = parsed.value("for").map(parse_span).transpose()?;
    let body = json!({ "forMs": for_ms, "why": parsed.value("why") });
    let client = client::connect(env)?;
    client::profile(&client, name, None)?;
    let done = client.post(&format!("profiles/{name}/lock"), &body)?;
    if parsed.flag("json") {
        cli::print_json(&done);
        return Ok(exit::OK);
    }
    cli::success(&locked_line(name, &done, crate::model::time::now_js()));
    Ok(exit::OK)
}

/// What a lock says for itself: `Locked "work" until 14:20 (other work); the router sends it nothing.`
#[must_use]
pub fn locked_line(name: &str, done: &Value, now_ms: f64) -> String {
    let when = done.get("until").and_then(Value::as_f64).map_or_else(
        || " until you unlock it".to_owned(),
        |at| {
            format!(
                " until {}",
                crate::model::time::local_clock(
                    crate::model::time::whole_ms(at),
                    crate::model::time::whole_ms(now_ms)
                )
            )
        },
    );
    let why = done
        .get("why")
        .and_then(Value::as_str)
        .map(|w| format!(" ({w})"))
        .unwrap_or_default();
    format!(
        "Locked \"{name}\"{when}{why}; the router sends it nothing. `zclaude account unlock {name}` gives it back."
    )
}

/// `zclaude account unlock <name> [--json]`.
pub fn unlock(parsed: &Parsed, env: &Env) -> Outcome {
    let name = parsed.arg(1).unwrap_or_default();
    let client = client::connect(env)?;
    client::profile(&client, name, None)?;
    let done = client.delete(&format!("profiles/{name}/lock"))?;
    if parsed.flag("json") {
        cli::print_json(&done);
        return Ok(exit::OK);
    }
    cli::success(&format!(
        "Unlocked \"{name}\"; the router can use it again."
    ));
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn a_length_is_a_number_and_a_unit() {
        for (text, ms) in [
            ("30m", 1_800_000),
            ("2h", 7_200_000),
            ("1d", 86_400_000),
            ("1w", 604_800_000),
            ("45s", 45_000),
            ("90", 5_400_000),
            (" 3H ", 10_800_000),
        ] {
            assert_eq!(parse_span(text).unwrap(), ms, "{text}");
        }
        for bad in [
            "",
            "m",
            "0h",
            "-2h",
            "2x",
            "1.5h",
            "2h30m",
            "99999999999999999999d",
        ] {
            let error = parse_span(bad).unwrap_err();
            assert_eq!(error.code, exit::USAGE, "{bad}");
            assert_eq!(
                error.hint.as_deref(),
                Some("Use a length like 30m, 2h or 1d.")
            );
        }
    }

    #[test]
    fn the_command_line_reads_the_name_the_length_and_the_reason() {
        let parsed = cli::parse(&argv("account lock work --for 2h --why other-work")).unwrap();
        assert_eq!(parsed.command, "account");
        assert_eq!(parsed.arg(0), Some("lock"));
        assert_eq!(parsed.arg(1), Some("work"));
        assert_eq!(parsed.value("for"), Some("2h"));
        assert_eq!(parsed.value("why"), Some("other-work"));
        let bare = cli::parse(&argv("account unlock work --json")).unwrap();
        assert_eq!((bare.arg(0), bare.arg(1)), (Some("unlock"), Some("work")));
        assert!(bare.flag("json"));
        assert!(cli::parse(&argv("account lock work --for")).is_err());
    }

    #[test]
    fn the_confirmation_names_the_end_and_the_reason() {
        let now = 1_766_300_000_000.0;
        let timed = json!({ "name": "work", "locked": true, "until": 1_766_307_200_000_u64, "why": "desktop" });
        let line = locked_line("work", &timed, now);
        assert!(line.starts_with("Locked \"work\" until "), "{line}");
        assert!(
            line.contains("(desktop); the router sends it nothing."),
            "{line}"
        );
        assert!(
            line.ends_with("`zclaude account unlock work` gives it back."),
            "{line}"
        );
        let open = json!({ "name": "work", "locked": true, "until": null, "why": null });
        assert_eq!(
            locked_line("work", &open, now),
            "Locked \"work\" until you unlock it; the router sends it nothing. `zclaude account unlock work` gives it back."
        );
    }
}
