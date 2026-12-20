// zclaude's management app. Served by the daemon; every value comes from its
// /__zclaude/api endpoints. Built with DOM calls only (no innerHTML), so a
// profile name or a server reply can never become markup.
const API = "/__zclaude/api";
const REFRESH_MS = 10_000;
const WINDOW_NAMES = { fiveHour: "5-hour", weekly: "Weekly" };

function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (key === "class") node.className = value;
    else if (key === "text") node.textContent = value;
    else node.setAttribute(key, value);
  }
  for (const child of children) if (child) node.append(child);
  return node;
}

function untilText(ms) {
  if (!ms) return "";
  const left = ms - Date.now();
  if (left <= 0) return "resetting";
  const minutes = Math.round(left / 60_000);
  if (minutes < 60) return `resets in ${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `resets in ${hours}h ${minutes % 60}m`;
  return `resets in ${Math.round(hours / 24)}d`;
}

function level(pct, critical) {
  if (critical || pct >= 90) return "hot";
  if (pct >= 70) return "warn";
  return "ok";
}

function windowRow(win) {
  const pct = Math.max(0, Math.min(100, win.pct));
  const fill = el("div", { class: level(pct, win.critical) });
  // CSSOM writes are allowed by the page's style-src 'self' policy; inline style attributes are not.
  fill.style.width = `${pct}%`;
  const figure = el("span", {}, el("span", { class: "pct", text: `${Math.round(pct)}%` }));
  figure.append(` ${untilText(win.resetsAtMs)}`);
  return el(
    "div",
    { class: "window" },
    el(
      "div",
      { class: "window-label" },
      el("span", { text: `${WINDOW_NAMES[win.name] ?? win.name}${win.critical ? " (critical)" : ""}` }),
      figure,
    ),
    el("div", { class: "bar" }, fill),
  );
}

function accountCard(account) {
  const flags = [
    account.signedOut && "signed out",
    account.refreshExpired && "login expired",
    account.quarantined && "quarantined",
    account.drifted && "signed in to another account",
  ].filter(Boolean);
  const card = el(
    "article",
    { class: "card" },
    el(
      "div",
      { class: "card-head" },
      el("span", { class: "name", text: account.name }),
      el("span", { class: "plan", text: account.plan }),
    ),
  );
  if (flags.length > 0)
    card.append(el("div", { class: "flags" }, ...flags.map((f) => el("span", { class: "flag", text: f }))));
  if (account.windows.length > 0) for (const win of account.windows) card.append(windowRow(win));
  else card.append(el("p", { class: "empty", text: "No usage seen yet." }));
  const sessions = account.sessions === 1 ? "1 session open" : `${account.sessions} sessions open`;
  card.append(el("div", { class: "card-foot", text: sessions }));
  return card;
}

function pill(label, value, tone) {
  return el("span", { class: `pill ${tone ?? ""}` }, document.createTextNode(`${label} `), el("b", { text: value }));
}

function render(data) {
  document.getElementById("version").textContent = data.version ? `daemon ${data.version}` : "";
  const router = data.router ?? {};
  const pills = document.getElementById("pills");
  pills.replaceChildren(
    pill("zclaude", data.off ? "off" : "on", data.off ? "hot" : "ok"),
    pill("router", router.enabled ? `on, ${router.mode ?? "sticky"}` : "off", router.enabled ? "ok" : "warn"),
    pill("permissions", data.permissionMode ?? "claude", data.permissionMode === "bypass" ? "hot" : ""),
  );
  const notice = document.getElementById("notice");
  notice.hidden = !data.off;
  notice.textContent = data.off
    ? `zclaude is switched off${data.offSince ? ` since ${new Date(data.offSince).toLocaleString()}` : ""}.`
    : "";
  const accounts = data.accounts ?? [];
  document
    .getElementById("accounts")
    .replaceChildren(
      ...(accounts.length > 0
        ? accounts.map(accountCard)
        : [el("p", { class: "empty", text: "No Claude accounts yet." })]),
    );
  const others = data.profiles ?? [];
  document.getElementById("others-title").hidden = others.length === 0;
  document
    .getElementById("others")
    .replaceChildren(
      ...others.map((p) =>
        el(
          "li",
          {},
          document.createTextNode(p.name),
          el("span", { class: "kind", text: p.kind === "zai" ? "Z.ai" : `local, ${p.url}` }),
        ),
      ),
    );
  document.getElementById("updated").textContent = `Updated ${new Date().toLocaleTimeString()}`;
}

async function refresh() {
  try {
    const response = await fetch(`${API}/overview`, { credentials: "same-origin", cache: "no-store" });
    if (response.status === 401) {
      document.getElementById("updated").textContent =
        "This page's session has ended: open it again with `zclaude open`.";
      return;
    }
    render(await response.json());
  } catch {
    document.getElementById("updated").textContent = "The zclaude daemon is not answering.";
  }
}

refresh();
setInterval(refresh, REFRESH_MS);
