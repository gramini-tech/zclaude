// The sessions as a chat: in the side bar, and each in a tab of its own beside the code. It shows the page of
// a session that the console and the phone show, with no menu around it, so there is one page to
// keep. Around it is what only the editor can do: open a file at its line or a change as a diff,
// and put the marked text into the message. Closing a chat leaves its session at work.

"use strict";

const { basename } = require("node:path");
const vscode = require("vscode");
const { Frame } = require("./frame.js");
const { openDiff, openFile } = require("./files.js");
const { log, state, tell } = require("./host.js");
const { TAB, openConsole, reason } = require("./panel.js");

const VIEW = "cdeck.chat";
const TAB_TYPE = "cdeck.chatTab";
/** Where the side bar's chat was, kept for the folder that is open. */
const PLACE = "cdeck.chat.place";
const LIST = "#sessions";

/** The hash of a session's page: `name` is its id, after its machine's when that is another one. */
function sessionHash(name) {
  return `#session/${name.split("/").map(encodeURIComponent).join("/")}`;
}

const isSession = (hash) => hash?.startsWith("#session/") ?? false;

/** One chat: a page, where it is, and marked text that waits for a session to be chosen. */
class Chat {
  /**
   * @param {import("vscode").Webview} webview
   * @param {{column: number, called: (title: string) => void, moved?: (hash: string) => void}} holder where files
   *   open, and what is told of the page
   */
  constructor(webview, holder) {
    this.holder = holder;
    this.wanted = LIST;
    this.marked = null;
    /** Whether the daemon was away when the page was to open. */
    this.isWaiting = false;
    this.frame = new Frame(webview, { alone: true, hear: (message) => this.hear(message) });
  }

  /** The hash of what is shown, or is to be once the page is up. */
  get place() {
    return this.frame.place ?? this.wanted;
  }

  /** Show `hash`: the page that is up goes there, else one is opened there. */
  async go(hash) {
    this.wanted = hash;
    if (this.frame.place !== null) {
      this.frame.tell({ cdeck: "go", hash });
      return;
    }
    try {
      await this.frame.open(hash);
    } catch (error) {
      log(`chat: ${error.message}`);
      this.frame.sorry(`${reason(error)} The sessions show here as soon as it answers.`);
      this.isWaiting = true;
    }
  }

  /** The daemon answers again: a chat that had no page gets one. */
  async wake() {
    if (!this.isWaiting) return;
    this.isWaiting = false;
    await this.go(this.wanted);
  }

  hear(message) {
    switch (message.cdeck) {
      case "at":
        this.arrived(message.hash);
        break;
      case "called":
        this.holder.called(String(message.title));
        break;
      case "page":
        openConsole({ hash: String(message.hash) });
        break;
      case "file":
        openFile(message, this.holder.column);
        break;
      case "diff":
        openDiff(message, this.holder.column);
        break;
      // Said by a newer page: nothing here knows it.
      default:
    }
  }

  arrived(hash) {
    this.wanted = hash;
    this.holder.moved?.(hash);
    if (!isSession(hash)) this.holder.called("");
    if (this.marked) this.give();
  }

  /** Put marked text into the message of the session that is shown; it waits while none is. */
  put(marked) {
    this.marked = marked;
    if (this.frame.place !== null) this.give();
  }

  give() {
    if (!isSession(this.frame.place)) {
      tell("Choose the session that the marked text goes to.");
      return;
    }
    this.frame.tell({ cdeck: "put", ...this.marked });
    this.marked = null;
  }
}

/** What gives the side bar its chat. `memory` is the window's own store: the chat opens where it was. */
function sideChat(memory) {
  return {
    async resolveWebviewView(view) {
      view.webview.options = { enableScripts: true };
      const chat = new Chat(view.webview, {
        column: vscode.ViewColumn.Active,
        called: (title) => {
          view.description = title;
        },
        moved: (hash) => memory.update(PLACE, hash),
      });
      state.side = { view, chat };
      view.onDidDispose(() => {
        state.side = undefined;
      });
      chat.marked = state.marked;
      state.marked = null;
      const hash = state.wanted ?? memory.get(PLACE, LIST);
      state.wanted = undefined;
      await chat.go(hash);
    },
  };
}

/** Show the side bar's chat, which the editor makes when it is shown first. */
async function showSide() {
  if (state.side) state.side.view.show();
  else await vscode.commands.executeCommand(`${VIEW}.focus`);
}

/** Open a session in the side bar's chat. */
async function openSession(name) {
  const hash = sessionHash(name);
  if (state.side) state.side.chat.go(hash);
  else state.wanted = hash;
  await showSide();
}

/** Open what the side bar's chat shows in a tab of its own, or go to the tab that shows it. */
async function openInTab() {
  const hash = state.side?.chat.place ?? LIST;
  const open = [...state.tabs].find(({ chat }) => chat.place === hash);
  if (open) {
    open.tab.reveal();
    return;
  }
  const tab = vscode.window.createWebviewPanel(TAB_TYPE, "Sessions", vscode.ViewColumn.Active, TAB);
  const chat = new Chat(tab.webview, {
    // Beside it: what the chat names is read next to it.
    column: vscode.ViewColumn.Beside,
    called: (title) => {
      tab.title = title || "Sessions";
    },
  });
  const held = { tab, chat };
  state.tabs.add(held);
  tab.onDidDispose(() => state.tabs.delete(held));
  await chat.go(hash);
}

/** What is marked in the editor: by path and lines, and word for word where the file on disk is another. */
function markedIn({ document, selection }) {
  const { start, end } = selection;
  // Up to the start of a line does not take that line in.
  const last = end.character === 0 && end.line > start.line ? end.line : end.line + 1;
  const isSaved = document.uri.scheme === "file" && !document.isDirty;
  return {
    path: isSaved ? document.uri.fsPath : null,
    name: basename(document.uri.fsPath || document.fileName),
    lines: [start.line + 1, last],
    text: document.getText(selection),
  };
}

/** Put the marked text into the message: of a chat's tab that is in sight, else of the side bar's. */
async function putMarked() {
  const { activeTextEditor: editor } = vscode.window;
  if (!editor || editor.selection.isEmpty) {
    tell("Mark the text first that your message is about.");
    return;
  }
  const marked = markedIn(editor);
  const beside = [...state.tabs].find(({ tab }) => tab.visible);
  if (beside) {
    beside.tab.reveal();
    beside.chat.put(marked);
    return;
  }
  if (state.side) state.side.chat.put(marked);
  else state.marked = marked;
  await showSide();
}

/** Every chat that had no page while the daemon was away. */
function wakeChats() {
  for (const { chat } of [state.side, ...state.tabs].filter(Boolean)) chat.wake();
}

/** The window goes: so do the tabs. */
function closeChats() {
  for (const { tab } of state.tabs) tab.dispose();
}

module.exports = { VIEW, closeChats, openInTab, openSession, putMarked, sideChat, wakeChats };
