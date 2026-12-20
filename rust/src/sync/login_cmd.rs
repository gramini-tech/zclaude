//! `zclaude sync login <machine> [account...] [--replace]` in the terminal, and in the editor
//! (`--editor`, the extension's `api sync-login <machine>`) as JSON lines.

use std::time::Duration;

use crate::model::cli::{CliError, Outcome, Stream, Style, exit, info, out, paint, success, warn};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::json;

use crate::sync::ask::say;
use crate::sync::login::{
    AccountView, IDLE_TIMEOUT, LoginReport, LoginUx, PICKUP_WAIT, sign_in_machine,
};
use crate::sync::on::open_url;

fn in_ssh(env: &Env) -> bool {
    ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|name| env.get(name).is_some_and(|v| !v.is_empty()))
}

fn cyan(text: &str) -> String {
    paint(text, Style::Cyan, Stream::Stderr)
}

pub fn command(home: &Home, env: &Env, names: &[String], replace: bool, editor: bool) -> Outcome {
    let (wanted, accounts) = names
        .split_first()
        .map_or((None, &[][..]), |(w, rest)| (Some(w.as_str()), rest));
    // Over SSH the browsers are on another machine: nothing opens here, and the page's network address is what to open.
    let open_here = !editor && !in_ssh(env);
    let on_page =
        |page: &str, links: &[(String, String)], lan: &[String], views: &[AccountView]| {
            if editor {
                say(&json!({ "event": "open", "url": page }));
            } else {
                announce(page, links, lan, views);
            }
            if open_here {
                open_url(page);
            }
        };
    let on_sent = |name: &str, index: usize, total: usize, target: &str| {
        if editor {
            say(&json!({ "event": "sent", "name": name }));
            say(
                &json!({ "event": "account", "name": name, "who": "", "index": index, "total": total }),
            );
        } else {
            success(&format!("  {name}: signed in, sent to {target}"));
        }
    };
    let on_wrong = |name: &str, why: &str| {
        if editor {
            say(&json!({ "event": "wrong", "name": name, "why": why }));
        } else {
            warn(&format!("  {name}: {why}; its link still works"));
        }
    };
    let on_waiting = |machine: &str| {
        if editor {
            say(&json!({ "event": "waiting", "machine": machine }));
        } else {
            info(&format!(
                "Waiting for {machine} to pick them up (it checks every 30 seconds)…"
            ));
        }
    };
    let sleep = |d: Duration| std::thread::sleep(d);
    let ux = LoginUx {
        on_page: &on_page,
        on_sent: &on_sent,
        on_wrong: &on_wrong,
        on_waiting: &on_waiting,
        sleep: &sleep,
        wait: PICKUP_WAIT,
        timeout: IDLE_TIMEOUT,
        linger: Duration::from_secs(2),
        endpoints: None,
    };
    let report =
        sign_in_machine(home, env, wanted, accounts, replace, &ux).map_err(CliError::from)?;
    if editor {
        say(&json!({
            "event": "done",
            "machine": report.machine,
            "installed": report.installed,
            "waiting": report.waiting,
            "failed": report.failed.iter().map(|(name, why)| json!({ "name": name, "why": why })).collect::<Vec<_>>(),
        }));
        return Ok(exit::OK);
    }
    print_report(&report);
    Ok(if report.failed.is_empty() {
        exit::OK
    } else {
        exit::USAGE
    })
}

/// Where the batch's page is, and each account's own link, for someone who keeps each account in
/// its own browser profile and pastes the links there.
fn announce(page: &str, links: &[(String, String)], lan: &[String], views: &[AccountView]) {
    let plural = if views.len() == 1 { "" } else { "s" };
    info(&format!("Sign in {} account{plural}:", views.len()));
    if let Some((network, others)) = lan.split_first() {
        info(&format!(
            "  from any device on your network: {}",
            cyan(network)
        ));
        for one in others {
            info(&format!("  or {}", cyan(one)));
        }
    }
    info(&format!("  on this machine: {}", cyan(page)));
    info("  Open each link in the browser profile where that account is signed in to claude.ai:");
    let width = views.iter().map(|v| v.name.len()).max().unwrap_or(0);
    for view in views {
        let link = links
            .iter()
            .find(|(n, _)| *n == view.name)
            .map_or("", |(_, l)| l.as_str());
        info(&format!(
            "  {:<width$}  {}  {}",
            view.name,
            cyan(link),
            paint(&view.who, Style::Grey, Stream::Stderr)
        ));
    }
}

/// The batch's outcome: done, waiting for the machine, and failed with the command that retries each.
fn print_report(report: &LoginReport) {
    let grey = |t: &str| paint(t, Style::Grey, Stream::Stdout);
    out(&paint(
        &format!(
            "{} of {} accounts signed in on {}",
            report.installed.len(),
            report.total,
            report.machine
        ),
        Style::Bold,
        Stream::Stdout,
    ));
    if !report.installed.is_empty() {
        out(&format!("  done     {}", report.installed.join(", ")));
    }
    if !report.waiting.is_empty() {
        out(&format!(
            "  waiting  {} {}",
            report.waiting.join(", "),
            grey(&format!(
                "({} installs them when it next syncs, within 24 h)",
                report.machine
            ))
        ));
    }
    for (name, why) in &report.failed {
        out(&format!(
            "  failed   {name}: {why}  -> zclaude sync login {} {name}",
            report.machine
        ));
    }
}
