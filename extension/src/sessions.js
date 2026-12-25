// The sessions of every machine in the editor: each question a team asks, asked once in the window
// in front, and the Sessions list: a team's page in the console, a new session in this folder.
//
// The teams and their questions come from `GET machines` (teams.js says what they are); an answer is
// an order like any surface's, sent from the editor, and the first answer wins wherever it is given.

"use strict";

const { randomBytes } = require("node:crypto");
const { basename, dirname } = require("node:path");
const vscode = require("vscode");
const { ask, isDown, readView, settings, view } = require("./calls.js");
const { folder, log, sayOutage, state, tell } = require("./host.js");
const { openConsole, sessionHash } = require("./panel.js");
const { nameOf, pickRows, placesOf, questionOf, questionsOf } = require("./teams.js");
const { reportTooOld } = require("./terminal.js");

/** An id of this editor's own, as the daemon makes its own: 16 random bytes as 32 hex characters. */
const freshId = () => randomBytes(16).toString("hex");

/**
 * Ask each open question once, the longest wait first, and only from the window in front (behind
 * another window a message is gone before it is read). Permissions are dialogs, one at a time, each
 * chosen from what is open when the one before closes; the other messages do not wait for each other,
 * since one that is left in the notification list would hold back every later one. Dismissing sends
 * nothing: the team goes on waiting, and the item still counts it. `cdeck.askInEditor` off turns
 * every message off.
 * @param {Array<any> | null} rows the teams of `GET machines`
 */
async function askQuestions(rows) {
  state.teams = rows;
  // Not when a question leaves a listing: a long log still being read leaves it out for a moment.
  const listed = new Set((Array.isArray(rows) ? rows : []).map((row) => row.opened?.id));
  for (const [id, session] of state.asked) if (!listed.has(session)) state.asked.delete(id);
  const messages = [];
  for (let one = nextQuestion(); one; one = nextQuestion()) {
    state.asked.set(one.ask.id, one.row.opened.id);
    const question = questionOf(one);
    if (question.kind === "warning") {
      state.dialog = true;
      try {
        await put(one, question);
      } finally {
        state.dialog = false;
      }
    } else messages.push(put(one, question));
  }
  await Promise.all(messages);
}

/** The next question this window may put now, of the last teams read; null when there is none. */
function nextQuestion() {
  if (!settings().get("askInEditor", true) || !vscode.window.state?.focused) return null;
  const open = questionsOf(state.teams).filter((one) => !state.asked.has(one.ask.id));
  return open.find((one) => !(state.dialog && one.ask.want?.kind === "permit")) ?? null;
}

/** Show one question and do what its button says. */
async function put(one, question) {
  const buttons = question.buttons.map((button) => ({ title: button.title }));
  const shown =
    question.kind === "warning"
      ? vscode.window.showWarningMessage(question.text, { modal: true }, ...buttons)
      : vscode.window.showInformationMessage(question.text, ...buttons);
  // A button comes back as the object that was given, so two with one title are still told apart.
  const at = buttons.indexOf(await shown);
  if (at === -1) return;
  if (question.buttons[at].value) await sendAnswer(one, question.buttons[at].value);
  else await openTeam(nameOf(one.team.lead));
}

/**
 * Send an answer as an order from the editor, under a fresh id. One the daemon says was already
 * given, or whose question is gone, is said quietly: somebody else was first.
 * @param {{row: any, ask: any}} one
 * @param {object} value `{allow: n}`, `{deny: why}` or a form's fields
 */
async function sendAnswer({ row, ask: asked }, value) {
  const what = `answer "${asked.title}"`;
  // The daemon here passes on what is for another machine.
  const at = row.at ? `at/${encodeURIComponent(row.at.id)}/` : "";
  const path = `${at}sessions/${encodeURIComponent(row.opened.id)}/orders`;
  try {
    const reply = await state.daemon.post(path, { id: freshId(), at: "editor", do: "answer", ask: asked.id, value });
    view().forget();
    if (reply?.taken === false) tell(`Sent. The team has not taken its answer to "${asked.title}" yet.`);
  } catch (error) {
    // Whatever it was, what is shown may have moved: it is read again.
    view().forget();
    if (isDown(error)) sayOutage(error);
    else if (error.kind === "refused" && [404, 409].includes(error.status))
      tell(`cdeck: "${asked.title}": ${error.message}.`);
    else {
      log(error.stack ?? error.message);
      tell(`Could not ${what}: ${error.message}${error.hint ? ` ${error.hint}` : ""}`, "error");
    }
  }
}

/**
 * The Sessions list: the teams that wait first, then those that work, then the rest, then a new
 * session in this folder. A team's row opens its page in the console. Given a team's name (the item's
 * click), that team opens with no list. A daemon without the list shows nothing and says nothing.
 * @param {string} [id]
 */
async function sessions(id) {
  if (id) {
    await openTeam(id);
    return;
  }
  if (await state.daemon.lacksApi()) {
    await reportTooOld();
    return;
  }
  // The list is opened on purpose: titles and ages are read again for it, which no announcement covers.
  view().heard({ kind: "session" });
  const { teams } = await readView();
  if (teams === null) {
    log("this cdeck gives no list of sessions; update it for the Sessions list");
    return;
  }
  const chosen = await vscode.window.showQuickPick(pickRows({ rows: teams, folder: folder() }), {
    title: "cdeck",
    placeHolder: "Open a team, or start one in this folder",
    matchOnDescription: true,
    matchOnDetail: true,
  });
  if (chosen?.action === "new") await newSession();
  else if (chosen?.id) await openTeam(chosen.id);
}

/** A team's page in the console, on a fresh link that carries the page's hash. */
function openTeam(id) {
  return openConsole({ hash: sessionHash(id) });
}

/** Start a session in this folder (asked for when the window has several), on the machine that is chosen, then open its page. */
async function newSession() {
  const cwd = await folderToOpen();
  if (!cwd) return;
  const { machines } = await view().current();
  const places = placesOf(machines);
  // With one machine there is nothing to choose.
  const place =
    places.length === 0
      ? { at: "" }
      : await vscode.window.showQuickPick(places, { placeHolder: "Which machine does the new session work on?" });
  if (!place) return;
  const id = freshId();
  const { ok, reply } = await vscode.window.withProgress(
    { location: vscode.ProgressLocation.Notification, title: "cdeck: starting the session" },
    () => ask("POST", "start", { id, cwd, at: place.at }, "start a session"),
  );
  if (!ok) return;
  if (reply?.note) tell(reply.note);
  await openTeam(reply?.at ? `${reply.at.id}/${id}` : id);
}

/** The folder a new session works in: the window's one, a choice among its several, or a path. */
async function folderToOpen() {
  const folders = (vscode.workspace.workspaceFolders ?? []).map((one) => one.uri.fsPath);
  if (folders.length === 0)
    return vscode.window.showInputBox({
      prompt: "The folder the new session works in",
      placeHolder: "/path/to/project",
    });
  if (folders.length === 1) return folders[0];
  const chosen = await vscode.window.showQuickPick(
    folders.map((path) => ({ label: basename(path), description: dirname(path), path })),
    { placeHolder: "Which folder does the new session work in?" },
  );
  return chosen?.path;
}

module.exports = { askQuestions, sessions };
