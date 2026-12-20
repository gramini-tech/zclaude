// Signing another machine's Claude accounts in from this one.
//
// A Claude login cannot be copied: its refresh token is single-use and
// rotates, so two machines refreshing one login sign each other out. What is
// sent instead is a new login, minted here for the other machine alone: this
// machine runs Claude Code's own OAuth sign-in (its public client, PKCE, a
// localhost callback) in the browser here, where the person's accounts are
// signed in; checks with Anthropic that the login is the profile's own account
// and organisation; and seals it to the target machine's device key in the
// vault folder. Nothing of it is kept here. The target's sync round opens it
// with its device key and installs it as that profile's login, the way Claude
// Code stores one, and from then on only the target refreshes it.

import { createHash, randomBytes } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { execFile } from "node:child_process";
import { createServer } from "node:http";
import { hostname, networkInterfaces } from "node:os";

import { faviconDataUrl } from "../ui/logo.js";
import { join } from "node:path";

import { parseCredential, readCredential, writeCredential } from "../credentials/keychain.js";
import { request } from "../http.js";
import { log } from "../logger.js";
import { claudeCredentialService } from "../profiles/keychain-name.js";
import { registerSecret } from "../redact.js";
import { keychainAvailable } from "../store.js";
import { BETA_HEADER, OAUTH_CLIENT_ID, TOKEN_URL } from "../usage/anthropic.js";
import { open, openFromDevice, seal, sealToDevice } from "./crypto.js";

/** Claude Code's authorize endpoint for a Claude subscription (its binary's CLAUDE_AI_AUTHORIZE_URL). */
const AUTHORIZE_URL = "https://claude.com/cai/oauth/authorize";
/**
 * Where Claude's consent sends a browser that cannot reach this machine's
 * localhost: a page showing the code to paste (Claude Code's MANUAL_REDIRECT_URL,
 * read from its 2.1.353 binary).
 */
export const PASTE_REDIRECT = "https://platform.claude.com/oauth/code/callback";
/** Whose a token is: the account and the organisation, as `zclaude` binds a profile to them. */
const PROFILE_URL = "https://api.anthropic.com/api/oauth/profile";
/** What Claude Code asks for when it signs in; the scopes a live login on this machine carries. */
export const SCOPES = Object.freeze([
  "user:profile",
  "user:inference",
  "user:sessions:claude_code",
  "user:mcp_servers",
  "user:file_upload",
  "user:plugins",
  "user:privacy_consents:write",
]);
/** How long the browser has for one account's consent. */
/** How long a sign-in waits with nobody on its pages; any visit starts the wait again. */
const CONSENT_TIMEOUT_MS = 10 * 60_000;
/** A login minted and not installed is deleted after this: it should not wait in the vault for ever. */
export const LOGIN_TTL_MS = 24 * 60 * 60_000;
/** Vault files carrying a login for a machine. */
const LOGIN_PREFIX = "login-";
export const loginName = (machine, profile) => `${LOGIN_PREFIX}${machine}-${profile}.json`;

const base64url = (bytes) => Buffer.from(bytes).toString("base64url");

/** The login was minted for an account other than the profile's. */
export class WrongAccount extends Error {
  constructor(got, want) {
    super(`this login is ${got}, not ${want}`);
    this.name = "WrongAccount";
    this.got = got;
    this.want = want;
  }
}

const escape = (value) => String(value ?? "").replaceAll(/[<>&"']/gu, (char) => `&#${char.codePointAt(0)};`);

/** The one stylesheet: a single column that reads on a phone as on a desktop, in the browser's light or dark. */
const STYLE = `
:root{color-scheme:light dark;--line:color-mix(in srgb,CanvasText 13%,transparent);--soft:color-mix(in srgb,CanvasText 5%,transparent);--muted:color-mix(in srgb,CanvasText 62%,transparent);--accent:#d97757;--ok:#2f9e6b;--bad:#d64545}
*{box-sizing:border-box}[hidden]{display:none!important}
body{margin:0;min-height:100vh;display:flex;justify-content:center;padding:clamp(1rem,6vh,4.5rem) 1rem;font:15px/1.55 -apple-system,BlinkMacSystemFont,"Segoe UI",system-ui,sans-serif;background:Canvas;color:CanvasText}
main{width:100%;max-width:44rem}
.brand{font-size:.75rem;letter-spacing:.09em;text-transform:uppercase;color:var(--muted)}
h1{font-size:1.5rem;line-height:1.25;font-weight:650;margin:.25rem 0 .5rem}
p{margin:.45rem 0}.muted{color:var(--muted)}.ok{color:var(--ok)}.bad{color:var(--bad)}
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
button:hover,.btn:hover{background:var(--soft)}.primary{background:var(--accent);border-color:var(--accent);color:#fff}.primary:hover{background:color-mix(in srgb,var(--accent) 86%,black)}
.note{margin:0;font-size:.85rem}.notice{padding:1.4rem 1.25rem}.notice h2{margin:0 0 .35rem;font-size:1.15rem}
footer{display:flex;flex-wrap:wrap;justify-content:space-between;align-items:center;gap:.75rem;margin-top:1rem;font-size:.85rem;color:var(--muted)}
@media (max-width:520px){body{font-size:14px}h1{font-size:1.25rem}.row,.notice{padding:.9rem}.line .btn,.line button{flex:1}}`;

/** One zclaude page. */
function page(body, { script = "", title = "zclaude · sign-in" } = {}) {
  return `<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="icon" href="${faviconDataUrl()}"><title>${escape(title)}</title><style>${STYLE}</style><main>${body}</main>${script ? `<script>${script}</script>` : ""}</html>`;
}

/** A page with one message in its card. */
const notice = (heading, body, { tone = "", script = "" } = {}) =>
  page(
    `<div class="brand">zclaude</div><div class="card"><div class="notice"><h2 class="${tone}">${heading}</h2>${body}</div></div>`,
    {
      script,
    },
  );

/** "address · organisation", as the pages and the terminal name an account. */
const named = (one) => [one?.email, one?.organization].filter(Boolean).join(" · ");

/** The Copy buttons, on every page that shows a link. */
const COPY_SCRIPT = `
for (const button of document.querySelectorAll("[data-copy]")) button.onclick = async () => {
  await navigator.clipboard.writeText(button.dataset.copy);
  button.textContent = "Copied"; setTimeout(() => (button.textContent = "Copy"), 1500);
};`;

/** The batch page's live part: pasted codes, statuses from /state, and Done once every account is in. */
const BATCH_SCRIPT = `${COPY_SCRIPT}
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
    document.querySelector("main").innerHTML = '<div class="brand">zclaude</div><div class="card"><div class="notice"><h2 class="' + (all ? "ok" : "") + '">' +
      (all ? "Done" : "Finished") + "</h2><p>" + (all ? "Every account is signed in for " + state.machine + ". You can close this tab." :
      done + " of " + state.accounts.length + " signed in for " + state.machine + ". The terminal lists the rest.") + "</p></div></div>";
    return;
  }
  timer = setTimeout(tick, 1500);
}
tick();`;

/**
 * Every account of the batch: who it is, its own link (opened in the browser
 * profile where that account is signed in to claude.ai, since Claude keeps one
 * account per browser profile and signs in whoever is signed in there), a Copy
 * button, and its status, which the page keeps current. Each row also takes
 * the code Claude shows when the link was opened on another device, where its
 * answer cannot come back to this machine on its own.
 */
function batchPage({ accounts, machine, base }) {
  const addresses = accounts.map((one) => String(one.email ?? "").toLowerCase());
  const rows = accounts
    .map((one) => {
      const link = `${base}a/${one.id}`;
      // Claude signs in whichever organisation claude.ai is set to in that browser profile, and offers no choice.
      const shared = one.email && addresses.filter((each) => each === one.email.toLowerCase()).length > 1;
      const org = shared
        ? `<p class="muted note">This address has more than one organisation: set claude.ai to <b>${escape(one.organization ?? "this one")}</b> in that browser profile before opening the link.</p>`
        : "";
      return `<div class="row"><div class="head"><span><span class="name">${escape(one.name)}</span> <span class="who">${escape(named(one))}</span></span><span class="pill" id="s-${one.id}">waiting</span></div>${org}
<p class="bad" id="w-${one.id}" hidden></p>
<div class="line" id="l-${one.id}"><code>${escape(link)}</code><button data-copy="${escape(link)}">Copy</button><a class="btn" href="${escape(link)}" target="_blank" rel="noopener">Open here</a></div>
<form class="line" id="p-${one.id}" data-id="${one.id}"><input name="code" autocomplete="off" placeholder="Opened on another device? Paste the code Claude shows"><button>Sign in</button></form></div>`;
    })
    .join("");
  return page(
    `<div class="brand">zclaude · sync login</div><h1>Sign in ${accounts.length} Claude account${accounts.length === 1 ? "" : "s"} for ${escape(machine)}</h1>
<p class="muted">Open each link in the browser profile where that account is signed in to claude.ai, and allow it there. On another device, Claude then shows a code: paste it into the account's row.</p><div class="card">${rows}</div>
<footer><span>A link can be used again if a try goes wrong.</span><button id="finish">Finish now</button></footer>`,
    { script: BATCH_SCRIPT, title: `zclaude · sign in for ${machine}` },
  );
}

/**
 * After one consent: signed in, another account (with where to try again), or not completed.
 * @param {"done" | "wrong" | "failed"} kind
 * @param {{one: object, link: string, got?: object, why?: string}} details
 */
function resultPage(kind, { one, got, link, why }) {
  if (kind === "done")
    return notice(
      "Signed in",
      `<p><b>${escape(one.name)}</b> · ${escape(named(one))}</p><p class="muted">You can close this tab.</p>`,
      {
        tone: "ok",
      },
    );
  const again = `<div class="line" style="margin-top:.9rem"><code>${escape(link)}</code><button data-copy="${escape(link)}">Copy</button><a class="btn primary" href="${escape(link)}" target="_blank" rel="noopener">Try again</a></div>`;
  if (kind === "wrong") {
    const sameAddress = got?.email && one.email && got.email.toLowerCase() === one.email.toLowerCase();
    const advice = sameAddress
      ? `Same address, another organisation. Claude signs in the organisation claude.ai is set to in this browser profile: switch claude.ai to <b>${escape(one.organization ?? "the other one")}</b>, then try again.`
      : `Open the link in the browser profile where <b>${escape(one.email ?? "that account")}</b> is signed in to claude.ai.`;
    return notice(
      "That was another account",
      `<p>Claude signed in <b>${escape(named(got) || "another account")}</b>, not <b>${escape(one.name)}</b> (${escape(named(one))}).</p><p>${advice}</p>${again}<p class="muted">Nothing was kept for that account.</p>`,
      { tone: "bad", script: COPY_SCRIPT },
    );
  }
  return notice("Not signed in", `<p>${escape(why)}</p>${again}`, { tone: "bad", script: COPY_SCRIPT });
}

/** This machine's own IPv4 addresses on the network. */
const ownAddresses = () =>
  Object.values(networkInterfaces())
    .flat()
    .filter((one) => one && one.family === "IPv4" && !one.internal)
    .map((one) => one.address);

/** Where tailscale's command may be, beyond PATH (a launchd job's PATH has no Homebrew). */
const TAILSCALE = [
  "tailscale",
  "/opt/homebrew/bin/tailscale",
  "/usr/local/bin/tailscale",
  "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];

/** This machine's name on the VPN (tailscale's MagicDNS, `mbp.gramini.lan`), or null. */
async function vpnName() {
  for (const command of TAILSCALE) {
    const out = await new Promise((resolve) => {
      execFile(command, ["status", "--json"], { timeout: 3000, windowsHide: true }, (error, stdout) =>
        resolve(error ? null : stdout),
      );
    });
    if (!out) continue;
    try {
      const name = JSON.parse(out)?.Self?.DNSName;
      return typeof name === "string" && name ? name.replace(/\.$/u, "") : null;
    } catch {
      return null;
    }
  }
  return null;
}

/** Every name another device may reach this machine by: its VPN name first, then its host name and addresses. */
async function lanHosts() {
  return [...new Set([await vpnName(), hostname(), ...ownAddresses()].filter(Boolean))];
}

/** Whether a request comes from a browser on this machine: only then can Claude's answer reach its localhost. */
function fromHere(req) {
  const address = String(req.socket?.remoteAddress ?? "").replace(/^::ffff:/u, "");
  return address === "127.0.0.1" || address === "::1" || ownAddresses().includes(address);
}

/** At most this much of a pasted code is read. */
const PASTE_LIMIT = 4096;

/** A request's body as text, refused past `PASTE_LIMIT`. */
function readBody(req) {
  return new Promise((resolve, reject) => {
    let text = "";
    req.setEncoding("utf8");
    req.on("data", (chunk) => {
      text += chunk;
      if (text.length <= PASTE_LIMIT) return;
      req.destroy();
      reject(new Error("too long"));
    });
    req.on("end", () => resolve(text));
    req.on("error", reject);
  });
}

/**
 * The local pages a batch of sign-ins runs through. Under a random path: `/`
 * lists the accounts, `/a/<id>` starts one attempt for one account (its own
 * PKCE verifier and state) and sends the browser to Claude's authorize page,
 * and `/state` is what the list polls. Claude hands the answer back to
 * `http://localhost:<port>/callback` (Claude Code's client takes any port);
 * a browser on another device cannot reach that, so the server listens on the
 * network as well, and an attempt opened from another device asks Claude to
 * show the code instead, which is pasted into the row and posted to
 * `/code/<id>`. Either way the code is exchanged and checked here
 * before anything is kept, and a consent made as another account is answered
 * with the way to try again while the rest of the batch goes on.
 */
async function serveBatch({ accounts, machine, timeoutMs, authorize, settle, onSettled, onWrong, here = fromHere }) {
  /** @type {{resolve: (value?: unknown) => void}} */
  let finish = { resolve: () => {} };
  const finished = new Promise((resolve) => {
    finish = { resolve };
  });
  const key = base64url(randomBytes(12));
  /** @type {Map<string, {state: string, verifier: string, challenge: string, redirectUri: string, id: string}>} */
  const attempts = new Map();
  /** The newest paste attempt per account, for a code pasted without its `#state`. */
  const pasting = new Map();
  const byId = new Map(accounts.map((one) => [one.id, one]));
  let port = 0;
  let timer = null;
  let over = false;
  const local = () => `http://localhost:${port}/${key}/`;
  // Links in the address the page was opened at, so a copied one works on the device it is pasted into.
  const baseFor = (req) => (req.headers.host ? `http://${req.headers.host}/${key}/` : local());
  const end = () => {
    if (over) return;
    over = true;
    clearTimeout(timer);
    finish.resolve();
  };
  // The wait starts again on every visit: someone switching browser profiles is still at it.
  const arm = () => {
    clearTimeout(timer);
    timer = setTimeout(end, timeoutMs);
    timer.unref?.();
  };
  const html = (res, status, body) =>
    res.writeHead(status, { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" }).end(body);
  const json = (res, status, value) =>
    res
      .writeHead(status, { "content-type": "application/json", "cache-control": "no-store" })
      .end(JSON.stringify(value));

  /**
   * Claude's code for one attempt, exchanged and checked; the account's status follows.
   * @returns {Promise<{kind: "done" | "wrong" | "failed", one: object, got?: object, why?: string}>}
   */
  async function conclude(attempt, code) {
    const one = byId.get(attempt.id);
    try {
      const settled = await settle(attempt, code, one);
      if (settled.ok) {
        // Sealed and sent before the row says so: a send that fails leaves it to try again.
        await onSettled(one, settled.value);
        one.status = "done";
        one.detail = null;
        if (accounts.every((each) => each.status === "done")) end();
        return { kind: "done", one };
      }
      one.status = "wrong";
      one.detail = `that was ${named(settled.wrong) || "another account"}`;
      onWrong(one, one.detail);
      return { kind: "wrong", one, got: settled.wrong };
    } catch (error) {
      one.status = "failed";
      one.detail = error.message;
      return { kind: "failed", one, why: `${error.message}.` };
    }
  }

  /** `/a/<id>`: one attempt, and the browser sent on to Claude's consent. */
  function begin(res, one, paste) {
    if (one.status === "done") {
      html(res, 200, resultPage("done", { one, link: local() }));
      return;
    }
    if (over) {
      html(
        res,
        200,
        notice("This sign-in has finished", "<p>Run <code>zclaude sync login</code> again for what is left.</p>"),
      );
      return;
    }
    const verifier = base64url(randomBytes(32));
    const attempt = {
      id: one.id,
      state: base64url(randomBytes(24)),
      verifier,
      challenge: base64url(createHash("sha256").update(verifier).digest()),
      redirectUri: paste ? PASTE_REDIRECT : `http://localhost:${port}/callback`,
    };
    attempts.set(attempt.state, attempt);
    if (paste) pasting.set(one.id, attempt);
    res.writeHead(302, { location: authorize(attempt, one) }).end();
  }

  /** `/callback`: the answer Claude handed back to this machine's localhost. */
  async function answer(url, res) {
    const attempt = attempts.get(url.searchParams.get("state") ?? "");
    if (!attempt) {
      html(res, 400, notice("Not signed in", "<p>This page was not an answer zclaude asked for.</p>", { tone: "bad" }));
      return;
    }
    attempts.delete(attempt.state);
    const one = byId.get(attempt.id);
    const link = `${local()}a/${one.id}`;
    const error = url.searchParams.get("error");
    const code = url.searchParams.get("code");
    if (error || !code) {
      one.status = "failed";
      one.detail = `Claude answered ${error ?? "with no code"}`;
      html(res, 200, resultPage("failed", { one, link, why: `Claude answered: ${error ?? "no code"}.` }));
      return;
    }
    const outcome = await conclude(attempt, code);
    html(res, 200, resultPage(outcome.kind, { ...outcome, link }));
  }

  /** `/code/<id>`: a code Claude showed on another machine, as `code#state` or bare. */
  async function pasted(req, res, one) {
    const text = (await readBody(req).catch(() => "")).trim();
    const [code, state] = text.split("#", 2);
    const attempt = (state && attempts.get(state)) || pasting.get(one.id);
    if (!code || !attempt || attempt.id !== one.id || attempt.redirectUri !== PASTE_REDIRECT) {
      json(res, 409, { status: one.status, detail: "open this account's link first, then paste the code it shows" });
      return;
    }
    attempts.delete(attempt.state);
    pasting.delete(one.id);
    const outcome = await conclude(attempt, code);
    json(res, 200, { status: outcome.one.status, detail: outcome.one.detail });
  }

  const handler = async (req, res) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    const root = `/${key}/`;
    if (url.pathname === "/callback") {
      await answer(url, res);
      return;
    }
    if (!url.pathname.startsWith(root)) {
      res.writeHead(404).end();
      return;
    }
    const rest = url.pathname.slice(root.length);
    const [what, id] = rest.split("/", 2);
    const one = id ? byId.get(id) : null;
    if (rest === "" && req.method === "GET") {
      arm();
      html(res, 200, batchPage({ accounts, machine, base: baseFor(req) }));
    } else if (rest === "state") {
      json(res, 200, {
        machine,
        finished: over,
        accounts: accounts.map(({ id: each, name, status, detail }) => ({ id: each, name, status, detail })),
      });
    } else if (rest === "finish" && req.method === "POST") {
      end();
      res.writeHead(204).end();
    } else if (what === "a" && one) {
      arm();
      // A browser on another device cannot be handed Claude's answer at this machine's localhost.
      begin(res, one, !here(req));
    } else if (what === "code" && one && req.method === "POST") {
      arm();
      await pasted(req, res, one);
    } else res.writeHead(404).end();
  };
  const serveRequest = (req, res) => {
    handler(req, res).catch(() => res.writeHead(500).end());
  };
  const servers = [createServer(serveRequest)];
  port = await new Promise((resolve, reject) => {
    servers[0].once("error", reject);
    // On the network as well as this machine, so a phone or another computer on the VPN can open it.
    servers[0].listen(0, "0.0.0.0", () =>
      resolve(/** @type {import("node:net").AddressInfo} */ (servers[0].address()).port),
    );
  });
  // IPv6 loopback on the same port, where this machine has one; without it a
  // browser that resolves localhost to ::1 first still falls back to IPv4.
  const six = createServer(serveRequest);
  six.once("error", () => {});
  six.listen(port, "::1");
  servers.push(six);
  arm();
  const close = () => {
    end();
    // Let the list's last poll see `finished` before the port goes away.
    setTimeout(() => {
      for (const server of servers) server.close();
    }, 2000).unref?.();
  };
  return {
    page: local(),
    lanPages: (await lanHosts()).map((host) => `http://${host}:${port}/${key}/`),
    link: (one) => `${local()}a/${one.id}`,
    finished,
    close,
  };
}

/**
 * Claude Code's subscription type for a profile answer: what the credential
 * blob it writes carries, which zclaude's ranking reads.
 */
function subscriptionOf(profile) {
  const kind = String(profile?.organization?.organization_type ?? "");
  if (kind.includes("enterprise")) return "enterprise";
  if (kind.includes("team")) return "team";
  if (profile?.account?.has_claude_max) return "max";
  if (profile?.account?.has_claude_pro) return "pro";
  return null;
}

/**
 * Whose an access token is.
 * @param {string} accessToken
 * @param {{fetchImpl?: typeof fetch}} [options]
 * @returns {Promise<{accountUuid: string, organizationUuid: string, email: string | null, organization: string | null, raw: object}>}
 */
async function tokenOwner(accessToken, { fetchImpl } = {}) {
  const response = await request({
    url: PROFILE_URL,
    headers: { Authorization: `Bearer ${accessToken}`, "anthropic-beta": BETA_HEADER },
    timeoutMs: 10_000,
    fetchImpl,
  });
  if (!response.ok) throw new Error(`Anthropic would not say whose the new login is (HTTP ${response.status})`);
  const body = response.json ?? {};
  return {
    accountUuid: body.account?.uuid ?? "",
    organizationUuid: body.organization?.uuid ?? "",
    email: body.account?.email ?? null,
    organization: body.organization?.name ?? null,
    raw: body,
  };
}

/**
 * Mint new Claude logins in this machine's browsers, a batch at once.
 *
 * One local page lists every account with its own link (`serveBatch`): each
 * link is opened in the browser profile where that account is signed in, and
 * goes on to Claude's consent. `check` throws WrongAccount for a login that is
 * not the account's: that consent is answered with the way to try again and
 * the batch goes on. `onSettled` hears each login as it arrives (to seal and
 * send it at once). The batch ends when every account is signed in, when
 * "Finish now" is pressed, or after `timeoutMs` with nobody on its pages.
 * The page is served on this machine's network addresses too (`onPage` hears
 * them, its VPN name first), for a browser on another device; `here` says
 * whether a request comes from a browser on this machine.
 * @param {{accounts: Array<{name: string, email?: string | null, organization?: string | null, check?: (owner: object) => void}>, machine?: string, openUrl?: (url: string) => unknown, onPage?: (page: string, links: Map<string, string>, lanPages: string[]) => void, onSettled?: (name: string, minted: {blob: object, owner: object}) => unknown, onWrong?: (name: string, why: string) => void, here?: (req: import("node:http").IncomingMessage) => boolean, fetchImpl?: typeof fetch, timeoutMs?: number, now?: () => number}} options
 * @returns {Promise<Map<string, {blob: object, owner: object} | {why: string}>>}
 */
export async function mintLogins({
  accounts,
  machine = "the other machine",
  openUrl = () => {},
  onPage = () => {},
  onSettled = () => {},
  onWrong = () => {},
  here = fromHere,
  fetchImpl,
  timeoutMs = CONSENT_TIMEOUT_MS,
  now = Date.now,
}) {
  const rows = accounts.map((one, index) => ({
    id: String(index + 1),
    name: one.name,
    email: one.email ?? null,
    organization: one.organization ?? null,
    check: one.check ?? (() => {}),
    status: "waiting",
    detail: null,
    minted: null,
  }));
  const authorize = ({ state, challenge, redirectUri }, one) => {
    const url = new URL(AUTHORIZE_URL);
    url.search = new URLSearchParams({
      code: "true",
      client_id: OAUTH_CLIENT_ID,
      response_type: "code",
      redirect_uri: redirectUri,
      scope: SCOPES.join(" "),
      code_challenge: challenge,
      code_challenge_method: "S256",
      state,
      ...(one.email && { login_hint: one.email }),
    }).toString();
    return url.href;
  };
  const settle = async ({ state, verifier, redirectUri }, code, one) => {
    registerSecret(code);
    const response = await request({
      method: "POST",
      url: TOKEN_URL,
      body: {
        grant_type: "authorization_code",
        code,
        redirect_uri: redirectUri,
        client_id: OAUTH_CLIENT_ID,
        code_verifier: verifier,
        state,
      },
      timeoutMs: 15_000,
      fetchImpl,
    });
    const grant = response.json ?? {};
    if (!response.ok || typeof grant.access_token !== "string" || typeof grant.refresh_token !== "string")
      throw new Error(`Claude would not exchange the sign-in for a login (HTTP ${response.status})`);
    registerSecret(grant.access_token);
    registerSecret(grant.refresh_token);
    const raw = await tokenOwner(grant.access_token, { fetchImpl });
    const owner = {
      accountUuid: raw.accountUuid,
      organizationUuid: raw.organizationUuid,
      email: raw.email,
      organization: raw.organization,
    };
    try {
      one.check(owner);
    } catch (error) {
      if (!(error instanceof WrongAccount)) throw error;
      // Dropped unused: its refresh token is never spent, so it holds nothing anyone can use.
      log.info("sync", "consent made as another account; waiting for the right one", {
        profile: one.name,
        got: owner.accountUuid,
      });
      return { ok: false, wrong: owner };
    }
    const blob = {
      claudeAiOauth: {
        accessToken: grant.access_token,
        refreshToken: grant.refresh_token,
        expiresAt: now() + (Number(grant.expires_in) || 3600) * 1000,
        scopes: typeof grant.scope === "string" ? grant.scope.split(" ").filter(Boolean) : [...SCOPES],
        subscriptionType: subscriptionOf(raw.raw),
        rateLimitTier: raw.raw.organization?.rate_limit_tier ?? null,
      },
    };
    log.info("sync", "login minted for another machine", { account: owner.accountUuid, org: owner.organizationUuid });
    return { ok: true, value: { blob, owner } };
  };
  const server = await serveBatch({
    accounts: rows,
    machine,
    timeoutMs,
    authorize,
    settle,
    onSettled: async (one, minted) => {
      await onSettled(one.name, minted);
      one.minted = minted;
    },
    onWrong: (one, why) => onWrong(one.name, why),
    here,
  });
  try {
    onPage(server.page, new Map(rows.map((one) => [one.name, server.link(one)])), server.lanPages);
    await openUrl(server.page);
    await server.finished;
    return new Map(
      rows.map((one) => [
        one.name,
        one.minted ?? {
          why: one.detail ?? (one.status === "waiting" ? "not signed in before the batch ended" : one.status),
        },
      ]),
    );
  } finally {
    server.close();
  }
}

/**
 * Refuse a login that is not the profile's account: both uuids, because one
 * address holds a company seat and a personal plan that differ only in the
 * organisation (profile-is-an-account).
 * @param {{accountUuid?: string, organizationUuid?: string, email?: string | null, organization?: string | null}} owner
 * @param {{account?: {accountUuid?: string, organizationUuid?: string, email?: string, organization?: string} | null, name: string}} record
 */
export function checkOwner(owner, record) {
  const want = record.account;
  // A profile not bound to an account has nothing to check a login against, so it takes none.
  if (!want?.accountUuid || !want?.organizationUuid)
    throw new Error(`"${record.name}" is not bound to an account yet; sign it in on the machine that has it first`);
  if (owner.accountUuid === want.accountUuid && owner.organizationUuid === want.organizationUuid) return;
  const said = (one) => [one?.email, one?.organization].filter(Boolean).join(" · ") || "another account";
  throw new WrongAccount(said(owner), `${record.name}'s (${said(want)})`);
}

/**
 * A login sealed to one machine: a random key sealed to its device key, and
 * the login encrypted under that key, both bound to the file's name.
 * @returns {{name: string, text: string}}
 */
export function sealLogin({ blob, owner, machine, publicKey, profile, from, replace = false, now = Date.now() }) {
  const name = loginName(machine, profile);
  const key = randomBytes(32);
  const body = {
    v: 1,
    machine,
    profile,
    from,
    replace,
    at: now,
    expiresAt: now + LOGIN_TTL_MS,
    key: sealToDevice(key, publicKey, name),
    // The account goes inside the seal with the login, so the receiver checks it against its own record.
    login: seal(
      key,
      JSON.stringify({ blob, owner: { accountUuid: owner?.accountUuid, organizationUuid: owner?.organizationUuid } }),
      name,
    ),
  };
  return { name, text: JSON.stringify(body) };
}

/**
 * Open a sealed login with this machine's device key.
 * @returns {{blob: object, owner: {accountUuid?: string, organizationUuid?: string}}} the login and whose it is
 */
export function openLogin(name, body, device) {
  const key = openFromDevice(body.key, device.privateKey, device.publicKey, name);
  const sealed = JSON.parse(open(key, body.login, name).toString("utf8"));
  return { blob: sealed.blob, owner: sealed.owner ?? {} };
}

/**
 * Send a login to a machine through the vault folder, replacing one waiting
 * for the same machine and profile.
 */
export async function sendLogin(drive, sealed, files = null) {
  const listed = files ?? (await drive.list());
  const waiting = listed.find((file) => file.name === sealed.name);
  if (waiting) await drive.update(waiting.id, sealed.text);
  else await drive.create(sealed.name, sealed.text);
}

/**
 * On the target, in every sync round: install each login sealed to this
 * machine, and remove what is installed, refused or expired. A login for a
 * profile that has not arrived here yet waits for the round that brings it.
 * @param {object} drive
 * @param {{files: Array<{id: string, name: string}>, machine: string, former?: string[], device: {publicKey: string, privateKey: string}, now: number, getRecord: (name: string) => Promise<object | null>, install: (record: object, blob: object, options: {replace: boolean}) => Promise<string>}} options
 * @returns {Promise<{installed: string[], kept: string[], failed: Array<{profile: string, why: string}>}>}
 */
export async function receiveLogins(drive, { files, machine, former = [], device, now, getRecord, install }) {
  const mine = new Set([machine, ...former]);
  const out = { installed: [], kept: [], failed: [] };
  const logins = files.filter((one) => one.name.startsWith(LOGIN_PREFIX));
  for (const file of logins) {
    const body = await drive
      .read(file.id)
      .then((text) => JSON.parse(text))
      .catch(() => null);
    if (!body || body.expiresAt < now) {
      // Any machine clears an expired or unreadable one: a login should not wait in the vault.
      await drive.remove(file.id).catch(() => {});
      continue;
    }
    if (!mine.has(body.machine)) continue;
    let opened;
    try {
      opened = openLogin(file.name, body, device);
    } catch (error) {
      out.failed.push({ profile: body.profile, why: `it could not be opened here (${error.message})` });
      await drive.remove(file.id).catch(() => {});
      continue;
    }
    const record = await getRecord(body.profile);
    if (!record) continue;
    try {
      // Checked again here, against this machine's own record: a profile never takes another account's login.
      checkOwner(opened.owner, record);
    } catch (error) {
      out.failed.push({ profile: body.profile, why: `not installed: ${error.message}` });
      await drive.remove(file.id).catch(() => {});
      continue;
    }
    const result = await install(record, opened.blob, { replace: body.replace === true }).catch((error) => {
      out.failed.push({ profile: body.profile, why: error.message });
      return "failed";
    });
    if (result === "installed") out.installed.push(body.profile);
    else if (result === "own-login") out.kept.push(body.profile);
    await drive.remove(file.id).catch(() => {});
  }
  return out;
}

/**
 * Write a login as a profile's own, in the store Claude Code reads it from
 * (the Keychain item named for the profile's directory, or its credentials
 * file). A working login the profile already holds (one with time left) is kept
 * unless `replace`. The login is never handed over in CLAUDE_CODE_OAUTH_TOKEN,
 * with which Claude Code has deleted the default login's Keychain item on exit
 * (anthropics/claude-code#37512); contract.test.js holds that line.
 * @param {{name: string, dir: string, credentialService?: string}} record
 * @param {object} blob a credential blob, `{claudeAiOauth: {...}}`
 * @param {{env?: NodeJS.ProcessEnv, platform?: NodeJS.Platform, security?: any, now?: number, replace?: boolean}} [options]
 * @returns {Promise<"installed" | "own-login">}
 */
export async function writeProfileLogin(
  record,
  blob,
  { env = process.env, platform = process.platform, security, now = Date.now(), replace = false } = {},
) {
  const text = JSON.stringify(blob);
  const keep = (current) => !replace && current && Number(current.claudeAiOauth?.expiresAt ?? 0) > now;
  if (keychainAvailable(env, platform)) {
    const service = record.credentialService ?? claudeCredentialService(record.dir);
    if (keep(parseCredential(await readCredential({ service, env, security })))) return "own-login";
    await writeCredential({ service, secret: text, env, security });
  } else {
    const path = join(record.dir, ".credentials.json");
    if (keep(parseCredential(await readFile(path, "utf8").catch(() => null)))) return "own-login";
    await mkdir(record.dir, { recursive: true, mode: 0o700 });
    await writeFile(path, `${text}\n`, { mode: 0o600 });
  }
  return "installed";
}
