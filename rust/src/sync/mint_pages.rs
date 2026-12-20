//! The pages `sync login` serves on this machine while accounts sign in (the batch
//! list, and the answer after each consent). One column that reads on a phone as on
//! a desktop, in the browser's light or dark.

use serde_json::Value;

const STYLE: &str = r"
:root{color-scheme:light dark;--line:color-mix(in srgb,CanvasText 13%,transparent);--soft:color-mix(in srgb,CanvasText 5%,transparent);--muted:color-mix(in srgb,CanvasText 62%,transparent);--accent:#d97757;--ok:#2f9e6b;--bad:#d64545}
*{box-sizing:border-box}[hidden]{display:none!important}
body{margin:0;min-height:100vh;display:flex;justify-content:center;padding:clamp(1rem,6vh,4.5rem) 1rem;font:15px/1.55 -apple-system,BlinkMacSystemFont,'Segoe UI',system-ui,sans-serif;background:Canvas;color:CanvasText}
main{width:100%;max-width:44rem}.brand{font-size:.75rem;letter-spacing:.09em;text-transform:uppercase;color:var(--muted)}
h1{font-size:1.5rem;line-height:1.25;font-weight:650;margin:.25rem 0 .5rem}p{margin:.45rem 0}.muted{color:var(--muted)}.ok{color:var(--ok)}.bad{color:var(--bad)}
.card{margin-top:1.25rem;border:1px solid var(--line);border-radius:14px;overflow:hidden}
.row{display:grid;grid-template-columns:minmax(0,1fr);gap:.65rem;padding:1rem 1.15rem}.row+.row{border-top:1px solid var(--line)}
.head{display:flex;flex-wrap:wrap;justify-content:space-between;align-items:baseline;gap:.35rem 1rem}
.name{font-weight:600}.who{color:var(--muted);font-size:.9rem;overflow-wrap:anywhere}
.pill{font-size:.78rem;padding:.12rem .65rem;border-radius:999px;background:var(--soft);color:var(--muted);white-space:nowrap}
.pill.ok{color:var(--ok);background:color-mix(in srgb,var(--ok) 14%,transparent)}.pill.bad{color:var(--bad);background:color-mix(in srgb,var(--bad) 12%,transparent)}
.line{display:flex;flex-wrap:wrap;gap:.5rem}
.line code,.line input{flex:1 1 15rem;min-width:0;font:13px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace;padding:.5rem .65rem;border:1px solid var(--line);border-radius:8px;background:var(--soft);color:inherit;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.line code{user-select:all}
button,.btn{font:inherit;font-size:.85rem;text-align:center;padding:.45rem .95rem;border:1px solid var(--line);border-radius:8px;background:Canvas;color:inherit;cursor:pointer;text-decoration:none;white-space:nowrap}
button:hover,.btn:hover{background:var(--soft)}.primary{background:var(--accent);border-color:var(--accent);color:#fff}
.note{margin:0;font-size:.85rem}.notice{padding:1.4rem 1.25rem}.notice h2{margin:0 0 .35rem;font-size:1.15rem}
footer{display:flex;flex-wrap:wrap;justify-content:space-between;align-items:center;gap:.75rem;margin-top:1rem;font-size:.85rem;color:var(--muted)}";

const COPY_SCRIPT: &str = r#"
for (const button of document.querySelectorAll("[data-copy]")) button.onclick = async () => {
  await navigator.clipboard.writeText(button.dataset.copy);
  button.textContent = "Copied"; setTimeout(() => (button.textContent = "Copy"), 1500);
};"#;

/// The batch page's live part: pasted codes, statuses from /state, and Done once every account is in.
const BATCH_SCRIPT: &str = r##"
for (const form of document.querySelectorAll("form[data-id]")) form.onsubmit = async (event) => {
  event.preventDefault();
  const code = form.elements.code.value.trim();
  if (code) await fetch(location.pathname + "code/" + form.dataset.id, { method: "POST", body: code });
  form.elements.code.value = "";
  tick();
};
const finish = document.querySelector("#finish");
if (finish) finish.onclick = () => fetch(location.pathname + "finish", { method: "POST" }).then(tick);
const say = { waiting: "waiting", done: "signed in", wrong: "another account", failed: "not signed in" };
let timer;
async function tick() {
  clearTimeout(timer);
  let state;
  try { state = await (await fetch(location.pathname + "state", { cache: "no-store" })).json(); } catch { return; }
  for (const one of state.accounts) {
    const pill = document.getElementById("s-" + one.id);
    if (!pill) continue;
    pill.textContent = say[one.status];
    pill.className = "pill " + (one.status === "done" ? "ok" : one.status === "waiting" ? "" : "bad");
    const why = document.getElementById("w-" + one.id);
    why.textContent = one.detail ?? "";
    why.hidden = !one.detail;
    for (const part of ["l-", "p-"]) {
      const node = document.getElementById(part + one.id);
      if (node) node.hidden = one.status === "done";
    }
  }
  if (state.finished) {
    const done = state.accounts.filter((one) => one.status === "done").length;
    const all = done === state.accounts.length;
    const main = document.querySelector("main");
    main.textContent = "";
    const card = document.createElement("div");
    card.className = "card";
    const note = document.createElement("div");
    note.className = "notice";
    const head = document.createElement("h2");
    head.className = all ? "ok" : "";
    head.textContent = all ? "Done" : "Finished";
    const text = document.createElement("p");
    text.textContent = all ? "Every account is signed in for " + state.machine + ". You can close this tab."
      : done + " of " + state.accounts.length + " signed in for " + state.machine + ". The terminal lists the rest.";
    note.append(head, text);
    card.append(note);
    main.append(card);
    return;
  }
  timer = setTimeout(tick, 1500);
}
tick();"##;

/// HTML-escape text, as a character reference for every markup character.
#[must_use]
pub fn escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '<' | '>' | '&' | '"' | '\'' => format!("&#{};", u32::from(c)),
            other => other.to_string(),
        })
        .collect()
}

fn page(body: &str, script: &str, title: &str) -> String {
    let script = if script.is_empty() {
        String::new()
    } else {
        format!("<script>{script}</script>")
    };
    format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><link rel=\"icon\" href=\"data:,\"><title>{}</title><style>{STYLE}</style><main>{body}</main>{script}</html>",
        escape(title)
    )
}

/// A page with one message in its card.
#[must_use]
pub fn notice(heading: &str, body: &str, tone: &str, script: &str) -> String {
    page(
        &format!(
            "<div class=\"brand\">zclaude</div><div class=\"card\"><div class=\"notice\"><h2 class=\"{tone}\">{heading}</h2>{body}</div></div>"
        ),
        script,
        "zclaude · sign-in",
    )
}

/// "address · organisation", as the pages and the terminal name an account.
#[must_use]
pub fn named(email: Option<&str>, organization: Option<&str>) -> String {
    [email, organization]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// One account row of the batch page.
pub struct PageRow<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub email: Option<&'a str>,
    pub organization: Option<&'a str>,
}

/// Every account of the batch: who it is, its own link (opened in the browser profile where that
/// account is signed in to claude.ai, since Claude keeps one account per browser profile), a Copy
/// button, and its status, which the page keeps current. Each row also takes the code Claude shows
/// when the link was opened on another device, where its answer cannot come back on its own.
#[must_use]
pub fn batch_page(rows: &[PageRow<'_>], machine: &str, base: &str) -> String {
    let addresses: Vec<String> = rows
        .iter()
        .map(|r| r.email.unwrap_or_default().to_lowercase())
        .collect();
    let body: String = rows
        .iter()
        .map(|r| {
            let link = format!("{base}a/{}", r.id);
            let shared = r.email.is_some_and(|e| addresses.iter().filter(|a| **a == e.to_lowercase()).count() > 1);
            let org = if shared {
                format!(
                    "<p class=\"muted note\">This address has more than one organisation: set claude.ai to <b>{}</b> in that browser profile before opening the link.</p>",
                    escape(r.organization.unwrap_or("this one"))
                )
            } else {
                String::new()
            };
            format!(
                "<div class=\"row\"><div class=\"head\"><span><span class=\"name\">{name}</span> <span class=\"who\">{who}</span></span><span class=\"pill\" id=\"s-{id}\">waiting</span></div>{org}\
<p class=\"bad\" id=\"w-{id}\" hidden></p>\
<div class=\"line\" id=\"l-{id}\"><code>{link}</code><button data-copy=\"{link}\">Copy</button><a class=\"btn\" href=\"{link}\" target=\"_blank\" rel=\"noopener\">Open here</a></div>\
<form class=\"line\" id=\"p-{id}\" data-id=\"{id}\"><input name=\"code\" autocomplete=\"off\" placeholder=\"Opened on another device? Paste the code Claude shows\"><button>Sign in</button></form></div>",
                name = escape(r.name),
                who = escape(&named(r.email, r.organization)),
                id = r.id,
                link = escape(&link),
            )
        })
        .collect::<Vec<String>>()
        .concat();
    let plural = if rows.len() == 1 { "" } else { "s" };
    page(
        &format!(
            "<div class=\"brand\">zclaude · sync login</div><h1>Sign in {n} Claude account{plural} for {machine}</h1>\
<p class=\"muted\">Open each link in the browser profile where that account is signed in to claude.ai, and allow it there. On another device, Claude then shows a code: paste it into the account's row.</p><div class=\"card\">{body}</div>\
<footer><span>A link can be used again if a try goes wrong.</span><button id=\"finish\">Finish now</button></footer>",
            n = rows.len(),
            machine = escape(machine),
        ),
        &format!("{COPY_SCRIPT}{BATCH_SCRIPT}"),
        &format!("zclaude · sign in for {machine}"),
    )
}

/// After one consent: signed in, another account (with where to try again), or not completed.
#[must_use]
pub fn result_page(
    kind: &str,
    row: &PageRow<'_>,
    got: Option<(&str, &str)>,
    link: &str,
    why: &str,
) -> String {
    if kind == "done" {
        return notice(
            "Signed in",
            &format!(
                "<p><b>{}</b> · {}</p><p class=\"muted\">You can close this tab.</p>",
                escape(row.name),
                escape(&named(row.email, row.organization))
            ),
            "ok",
            "",
        );
    }
    let again = format!(
        "<div class=\"line\" style=\"margin-top:.9rem\"><code>{l}</code><button data-copy=\"{l}\">Copy</button><a class=\"btn primary\" href=\"{l}\" target=\"_blank\" rel=\"noopener\">Try again</a></div>",
        l = escape(link)
    );
    if kind == "wrong" {
        let (got_email, got_org) = got.unwrap_or_default();
        let same_address =
            !got_email.is_empty() && row.email.is_some_and(|e| e.eq_ignore_ascii_case(got_email));
        let advice = if same_address {
            format!(
                "Same address, another organisation. Claude signs in the organisation claude.ai is set to in this browser profile: switch claude.ai to <b>{}</b>, then try again.",
                escape(row.organization.unwrap_or("the other one"))
            )
        } else {
            format!(
                "Open the link in the browser profile where <b>{}</b> is signed in to claude.ai.",
                escape(row.email.unwrap_or("that account"))
            )
        };
        let who = named(Some(got_email), Some(got_org));
        return notice(
            "That was another account",
            &format!(
                "<p>Claude signed in <b>{}</b>, not <b>{}</b> ({}).</p><p>{advice}</p>{again}<p class=\"muted\">Nothing was kept for that account.</p>",
                escape(if who.is_empty() {
                    "another account"
                } else {
                    &who
                }),
                escape(row.name),
                escape(&named(row.email, row.organization)),
            ),
            "bad",
            COPY_SCRIPT,
        );
    }
    notice(
        "Not signed in",
        &format!("<p>{}</p>{again}", escape(why)),
        "bad",
        COPY_SCRIPT,
    )
}

/// The batch's state as the page polls it.
#[must_use]
pub fn state_json(machine: &str, finished: bool, accounts: &[Value]) -> Value {
    serde_json::json!({ "machine": machine, "finished": finished, "accounts": accounts })
}
