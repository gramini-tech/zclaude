// What a session's AG-UI stream has given so far: its messages and its state. What of it counts is the
// daemon's to say (agui/tell.rs); the terminal keeps the same (agui/screen.rs), and both are held to
// one record of what is told (src/agui/tests/*.told.jsonl).

/** What cdeck adds to the standard on a message or an event. */
export const marks = (one) => one?.metadata?.cdeck ?? {};

/** What is known of a reply that says nothing stands with its calls. */
const marksOf = (message) => (message.metadata ? marks(message) : marks(message.toolCalls?.[0]));

/** The event of the log that a message began with; none while it is on its way. */
export const seqOf = (message) => marksOf(message).seq;

/** Whether the model kept some of its thoughts to itself. */
export const isHidden = (message) => Boolean(marksOf(message).hidden);

/** What activity a message is, by its name after `cdeck.`; none for one that is no activity. */
export const activityOf = (message) => message.activityType?.replace(/^cdeck\./u, "");

export const isOwner = (message) => message.role === "user" && !message.name;

/** The text of a message, whatever else is in it. */
export function wordsOf({ content }) {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .filter((part) => part.type === "text")
    .map((part) => part.text)
    .join("\n\n");
}

/** What a message shows: its blocks where they are more than its words. */
export function blocksOf(message) {
  const words = wordsOf(message);
  return marks(message).blocks ?? (words ? [{ kind: "text", text: words }] : []);
}

const isObject = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const nameIn = (part) => part.replaceAll("~1", "/").replaceAll("~0", "~");

/** `value` after one operation of RFC 6902, of those that the daemon sends. */
function patched(value, { op, path, value: put }) {
  const [, ...parts] = path.split("/");
  if (parts.length === 0) return put;
  const [name, ...rest] = parts;
  const key = nameIn(name);
  const copy = Array.isArray(value) ? [...value] : { ...value };
  if (rest.length > 0) {
    copy[key] = patched(copy[key], { op, path: `/${rest.join("/")}`, value: put });
  } else if (Array.isArray(copy)) {
    const at = key === "-" ? copy.length : Number(key);
    copy.splice(at, op === "add" ? 0 : 1, ...(op === "remove" ? [] : [put]));
  } else if (op === "remove") delete copy[key];
  else copy[key] = put;
  return copy;
}

const allPatched = (value, patch) => patch.reduce(patched, value);

export function createScreen() {
  let messages = [];
  /** Each message by its name, the message that holds each call, and the result of each. */
  let byId = new Map();
  let callers = new Map();
  let results = new Map();
  let state = {};
  let seq = 0;

  function index(message) {
    byId.set(message.id, message);
    for (const call of message.toolCalls ?? []) callers.set(call.id, message);
    if (message.toolCallId) results.set(message.toolCallId, message);
    seq = Math.max(seq, seqOf(message) ?? 0);
  }

  function hold(all) {
    messages = all;
    byId = new Map();
    callers = new Map();
    results = new Map();
    for (const message of all) index(message);
  }

  /** The message of that name, made where there is none. */
  function named(id, role) {
    const held = byId.get(id);
    if (held) return held;
    const made = { id, role };
    messages.push(made);
    byId.set(id, made);
    return made;
  }

  function begin({ messageId, role, name }) {
    const message = named(messageId, role);
    if (name) message.name = name;
    message.content ??= "";
    return message;
  }

  function say({ messageId, delta }) {
    const message = named(messageId, "assistant");
    if (typeof message.content === "string") message.content += delta;
    return message;
  }

  function called({ toolCallId: id, toolCallName: name, parentMessageId }) {
    if (callers.has(id)) return callers.get(id);
    const message = named(parentMessageId ?? id, "assistant");
    message.toolCalls ??= [];
    message.toolCalls.push({ id, type: "function", function: { name, arguments: "" } });
    callers.set(id, message);
    return message;
  }

  const callIn = (message, id) => message?.toolCalls.find((call) => call.id === id);

  function returned({ messageId, toolCallId, content }) {
    const message = named(messageId, "tool");
    Object.assign(message, { toolCallId, content });
    results.set(toolCallId, message);
    return message;
  }

  function showed({ messageId, activityType, content, patch, replace }) {
    if (replace === false && byId.has(messageId)) return byId.get(messageId);
    const message = named(messageId, "activity");
    message.activityType = activityType;
    message.content = patch ? allPatched(isObject(message.content) ? message.content : {}, patch) : content;
    return message;
  }

  /** A snapshot of what came after an event, with what is held of what came before it. */
  function snapshot(event) {
    const { after = -1 } = marks(event);
    const again = new Map(event.messages.map((message) => [message.id, message]));
    const stay = messages.flatMap((message) => {
      const now = again.get(message.id) ?? (seqOf(message) <= after ? message : null);
      return now ?? [];
    });
    const known = new Set(stay.map((message) => message.id));
    hold([...stay, ...event.messages.filter((message) => !known.has(message.id))]);
    return null;
  }

  function setState(next) {
    state = next;
    return null;
  }

  /** What each event does; it answers the message that it changed. */
  const TAKE = {
    TEXT_MESSAGE_START: begin,
    REASONING_MESSAGE_START: begin,
    TEXT_MESSAGE_CONTENT: say,
    REASONING_MESSAGE_CONTENT: say,
    TEXT_MESSAGE_END: ({ messageId }) => named(messageId, "assistant"),
    REASONING_MESSAGE_END: ({ messageId }) => named(messageId, "reasoning"),
    TOOL_CALL_START: called,
    TOOL_CALL_ARGS({ toolCallId, delta }) {
      const message = callers.get(toolCallId);
      const call = callIn(message, toolCallId);
      if (call) call.function.arguments += delta;
      return message;
    },
    TOOL_CALL_END: ({ toolCallId }) => callers.get(toolCallId),
    TOOL_CALL_RESULT: returned,
    ACTIVITY_SNAPSHOT: showed,
    ACTIVITY_DELTA: showed,
    MESSAGES_SNAPSHOT: snapshot,
    STATE_SNAPSHOT: ({ snapshot: whole }) => setState(whole),
    STATE_DELTA: ({ delta }) => setState(allPatched(state, delta)),
  };

  return {
    get messages() {
      return messages;
    },
    get state() {
      return state;
    },
    /** The last event of the log that something was told of. */
    get seq() {
      return seq;
    },
    message: (id) => byId.get(id),
    resultOf: (call) => results.get(call),
    /** Take one event; answers the message that it changed. An event of a newer version changes none. */
    take(event) {
      const message = Object.hasOwn(TAKE, event.type) ? TAKE[event.type](event) : null;
      if (!message) return null;
      const one = event.toolCallId && event.type !== "TOOL_CALL_RESULT" ? callIn(message, event.toolCallId) : message;
      if (event.metadata) one.metadata = { ...one.metadata, ...event.metadata };
      if (event.subagentRunId) message.subagentRunId = event.subagentRunId;
      seq = Math.max(seq, seqOf(message) ?? 0);
      return message;
    },
    /** Put the messages of an earlier stretch before what is held; answers those that were not held. */
    before(earlier) {
      const fresh = earlier.filter((message) => !byId.has(message.id));
      hold([...fresh, ...messages]);
      return fresh;
    },
    /** Let go of what began with event `last` or before it. */
    forget(last) {
      hold(messages.filter((message) => !(seqOf(message) <= last)));
    },
  };
}
