//! One value in a person's `.wslconfig` or `/etc/wsl.conf`, with every other line left as it is.

/// The text with `key` of `section` at `value`; `None` when it says so already.
#[must_use]
pub fn set(text: &str, section: &str, key: &str, value: &str) -> Option<String> {
    put(text, section, key, value, true)
}

/// The text with `key` at `value` where it has none; `None` when it has one, whatever it is.
#[must_use]
pub fn or_else(text: &str, section: &str, key: &str, value: &str) -> Option<String> {
    put(text, section, key, value, false)
}

fn put(text: &str, section: &str, key: &str, value: &str, over: bool) -> Option<String> {
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let want = format!("{key}={value}");
    let mut is_in = false;
    let mut header = None;
    let mut found = None;
    for (n, line) in lines.iter().enumerate() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            is_in = name.trim().eq_ignore_ascii_case(section);
            if is_in && header.is_none() {
                header = Some(n);
            }
        } else if is_in
            && let Some((name, now)) = line.split_once('=')
            && name.trim().eq_ignore_ascii_case(key)
        {
            found = Some((n, now.trim().eq_ignore_ascii_case(value)));
        }
    }
    match (found, header) {
        (Some((_, true)), _) => return None,
        (Some(_), _) if !over => return None,
        (Some((n, _)), _) => {
            if let Some(line) = lines.get_mut(n) {
                *line = want;
            }
        }
        (None, Some(n)) => lines.insert(n + 1, want),
        (None, None) => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.extend([format!("[{section}]"), want]);
        }
    }
    Some(lines.join(end) + end)
}
