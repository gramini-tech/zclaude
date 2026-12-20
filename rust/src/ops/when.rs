//! How long until a window resets and how long ago something happened, in the
//! units a table row has room for (Node's usage/when.js: "2h 8m", "45m", "6d 4h").

const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;
const DAY: f64 = 24.0 * HOUR;

/// A span of time short enough to end a row. Under a minute reads as "now".
fn duration(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        return String::new();
    }
    if ms < MINUTE {
        return "now".to_owned();
    }
    if ms < HOUR {
        let minutes = (ms / MINUTE).round();
        // 59m30s rounds to 60 minutes, which is an hour and should say so.
        return if minutes >= 60.0 {
            "1h".to_owned()
        } else {
            format!("{minutes}m")
        };
    }
    if ms < DAY {
        let hours = (ms / HOUR).floor();
        let minutes = ((ms % HOUR) / MINUTE).round();
        return if minutes == 0.0 {
            format!("{hours}h")
        } else if minutes >= 60.0 {
            format!("{}h", hours + 1.0)
        } else {
            format!("{hours}h {minutes}m")
        };
    }
    let days = (ms / DAY).floor();
    let hours = ((ms % DAY) / HOUR).round();
    if hours == 0.0 {
        format!("{days}d")
    } else if hours >= 24.0 {
        format!("{}d", days + 1.0)
    } else {
        format!("{days}d {hours}h")
    }
}

/// How long until `at` (epoch ms); empty when unknown or already past.
#[must_use]
pub fn countdown(at: Option<f64>, now: f64) -> String {
    at.map_or_else(String::new, |at| duration(at - now))
}

/// How long ago: "3m ago", "just now".
#[must_use]
pub fn elapsed(at: f64, now: f64) -> String {
    if at == 0.0 || !at.is_finite() {
        return String::new();
    }
    match duration(now - at).as_str() {
        "" => String::new(),
        "now" => "just now".to_owned(),
        since => format!("{since} ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_read_as_node_prints_them() {
        let cases = [
            (30_000.0, "now"),
            (45.0 * MINUTE, "45m"),
            (59.6 * MINUTE, "1h"),
            (2.0 * HOUR + 8.0 * MINUTE, "2h 8m"),
            (2.0 * HOUR + 59.7 * MINUTE, "3h"),
            (3.0 * HOUR, "3h"),
            (6.0 * DAY + 4.0 * HOUR, "6d 4h"),
            (6.0 * DAY + 23.7 * HOUR, "7d"),
            (2.0 * DAY, "2d"),
        ];
        for (ms, said) in cases {
            assert_eq!(countdown(Some(ms), 0.0), said, "{ms}");
        }
    }

    #[test]
    fn a_past_or_missing_time_says_nothing_and_elapsed_mirrors_it() {
        assert_eq!(countdown(Some(-1.0), 0.0), "");
        assert_eq!(countdown(None, 0.0), "");
        assert_eq!(elapsed(0.0, 100.0), "");
        assert_eq!(elapsed(1000.0, 1500.0), "just now");
        assert_eq!(elapsed(0.0 + 1.0, 3.0 * HOUR), "3h ago");
    }
}
