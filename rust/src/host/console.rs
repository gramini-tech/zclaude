//! Opening the management app: ask the running daemon for a one-time link (the
//! router token proves this is the command line), print it, and open it in the
//! browser unless `print_only`. The page itself lives in the daemon, never in
//! this process. `zclaude open` and the host's menu both come through here.

use anyhow::{Result, bail};
use serde_json::Value;

use crate::model::api::Client;
use crate::model::cli;
use crate::model::env::Env;
use crate::model::paths::Home;

/// `zclaude open [--print] [--lan]`.
pub fn open_app(print_only: bool, lan: bool) -> Result<()> {
    let client = daemon()?;
    let runtime = runtime()?;
    if lan {
        // One link per address (each is one use): the daemon names the address it was asked on.
        let addresses = network_addresses();
        if addresses.is_empty() {
            bail!("this machine has no LAN or VPN address");
        }
        for ip in addresses {
            match runtime.block_on(mint(&format!("{ip}:{}", client.port()), client.token())) {
                Ok(url) => cli::out(&url),
                Err(error) => cli::out(&format!("{ip}: {error:#}")),
            }
        }
        cli::out(
            "(each link: one use, valid for 60 seconds; ZCLAUDE_LISTEN=local in ~/.zclaude/settings keeps the daemon on this machine)",
        );
        return Ok(());
    }
    let url = link(&runtime, &client)?;
    cli::out(&url);
    cli::out("(one use, valid for 60 seconds)");
    if !print_only {
        open_browser(&url);
    }
    Ok(())
}

/// Open the console and print nothing: the host's menu does this over a child's screen.
pub fn open_quietly() -> Result<()> {
    let client = daemon()?;
    let url = link(&runtime()?, &client)?;
    open_browser(&url);
    Ok(())
}

/// The running daemon of this home, by the one way every client finds it (`Client::connect`).
fn daemon() -> Result<Client> {
    let home = Home::from_env(&Env::process())?;
    Client::connect(&home).map_err(|error| anyhow::anyhow!("{}", error.message))
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

/// A one-time link on this machine's loopback.
fn link(runtime: &tokio::runtime::Runtime, client: &Client) -> Result<String> {
    runtime.block_on(mint(
        &format!("127.0.0.1:{}", client.port()),
        client.token(),
    ))
}

/// A one-time console link from the daemon at `host`, proving the command line with the router token.
pub async fn mint(host: &str, token: &str) -> Result<String> {
    let response = reqwest::Client::new()
        .post(format!("http://{host}/__zclaude/ticket"))
        .bearer_auth(token)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await?;
    let status = response.status();
    let body: Value = response.json().await?;
    if !status.is_success() {
        bail!(
            "the daemon refused a link: {}",
            body.get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        );
    }
    body.get("url")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("the daemon's reply had no link"))
}

/// The default browser, with nothing said when there is none and nothing shared with this
/// terminal: no stdin, stdout or stderr (a failing opener must not print into the screen of
/// the program under the host, and a text browser must not take the keyboard), and no wait
/// for the opener to finish.
fn open_browser(url: &str) {
    let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("open", &[])
    } else if cfg!(windows) {
        ("cmd", &["/C", "start", ""])
    } else {
        ("xdg-open", &[])
    };
    let _ = std::process::Command::new(program)
        .args(args)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// This machine's IPv4 addresses other than loopback (LAN, VPN), for `open --lan`.
fn network_addresses() -> Vec<std::net::Ipv4Addr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => Some(ip),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testkit::Answer;

    /// The request `mint` makes, as the control plane's `POST /ticket` wants it.
    #[test]
    fn a_link_is_minted_with_the_router_token() {
        let (url, seen) = crate::model::testkit::http_server(|_| {
            Answer::ok(
                &serde_json::json!({ "ticket": "t1", "url": "http://127.0.0.1:1/__zclaude/app?ticket=t1" }),
            )
        });
        let host = url.trim_start_matches("http://");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let link = runtime.block_on(mint(host, "the-token")).unwrap();
        assert_eq!(link, "http://127.0.0.1:1/__zclaude/app?ticket=t1");
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].method, "POST");
        assert_eq!(seen[0].path(), "/__zclaude/ticket");
        assert_eq!(seen[0].header("authorization"), Some("Bearer the-token"));
    }

    #[test]
    fn a_refused_link_is_the_daemon_s_word() {
        let (url, _) = crate::model::testkit::http_server(|_| {
            Answer::status(403, r#"{"error":"only the command line can mint a link"}"#)
        });
        let host = url.trim_start_matches("http://");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let said = runtime.block_on(mint(host, "t")).unwrap_err().to_string();
        assert_eq!(
            said,
            "the daemon refused a link: only the command line can mint a link"
        );
    }
}
