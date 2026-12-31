// A minimal DOM for the console's view tests: enough of an element for
// rust/assets/app/dom.js to build with and for a test to read and click. It
// parses nothing and styles nothing; it keeps text, attributes, children and
// listeners.

const CLICKABLE = new Set(["BUTTON", "A"]);

export class FakeNode {
  constructor(tag) {
    this.tagName = tag.toUpperCase();
    this.children = [];
    this.parentNode = null;
    this.attributes = {};
    this.listeners = {};
    this.style = {};
    this.hidden = false;
    this.value = "";
    this.checked = false;
    this.disabled = false;
    this.ownText = "";
    this.dataset = {};
    this.open = false;
    this.isConnected = true;
    this.classList = {
      contains: (name) => this.className.split(/\s+/u).includes(name),
      add: (name) => this.classList.toggle(name, true),
      toggle: (name, force) => {
        const has = this.className.split(/\s+/u).includes(name);
        const on = force === undefined ? !has : force;
        if (on && !has) this.className = `${this.className} ${name}`.trim();
        if (!on && has)
          this.className = this.className
            .split(/\s+/u)
            .filter((c) => c !== name)
            .join(" ");
        return on;
      },
    };
  }

  /** Where it stands on the page: `top`, for a test that says so. */
  getBoundingClientRect() {
    return { top: this.top ?? 0 };
  }

  focus() {
    FakeNode.focused = this;
  }

  get firstElementChild() {
    return this.children.at(0) ?? null;
  }

  get lastElementChild() {
    return this.children.at(-1) ?? null;
  }

  get className() {
    return this.attributes.class ?? "";
  }

  set className(value) {
    this.attributes.class = value;
  }

  get textContent() {
    return this.ownText + this.children.map((child) => child.textContent).join("");
  }

  set textContent(value) {
    this.ownText = String(value);
    this.children = [];
  }

  append(...nodes) {
    for (const node of nodes) this.adopt(node);
  }

  adopt(node) {
    const child = typeof node === "string" ? textNode(node) : node;
    if (child.parentNode) child.parentNode.children = child.parentNode.children.filter((c) => c !== child);
    child.parentNode = this;
    this.children.push(child);
  }

  remove() {
    if (!this.parentNode) return;
    this.parentNode.children = this.parentNode.children.filter((child) => child !== this);
    this.parentNode = null;
  }

  insertBefore(node, before) {
    node.remove();
    const at = before ? this.children.indexOf(before) : this.children.length;
    this.children.splice(at, 0, node);
    node.parentNode = this;
  }

  replaceWith(node) {
    const at = this.parentNode?.children.indexOf(this) ?? -1;
    if (at !== -1) this.parentNode.children[at] = node;
    node.parentNode = this.parentNode;
  }

  replaceChildren(...nodes) {
    this.children = [];
    this.ownText = "";
    this.append(...nodes);
  }

  setAttribute(name, value) {
    this.attributes[name] = String(value);
    // As in a browser: an input's value attribute is what a fresh field holds.
    if (name === "value") this.value = String(value);
  }

  getAttribute(name) {
    return this.attributes[name] ?? null;
  }

  removeAttribute(name) {
    delete this.attributes[name];
  }

  addEventListener(type, handler) {
    this.listeners[type] ??= [];
    this.listeners[type].push(handler);
  }

  /** Run the listeners of `type` with an event a handler may refuse with `preventDefault()`. */
  dispatch(type, event = {}) {
    const sent = { defaultPrevented: false, ...event };
    sent.preventDefault = () => {
      sent.defaultPrevented = true;
    };
    const handlers = this.listeners[type] ?? [];
    for (const handler of handlers) handler(sent);
    return sent;
  }

  click() {
    if (!this.disabled) this.dispatch("click");
  }

  /** This node or the nearest one above it that is a `tag`, or has the attribute of `[name]`. */
  closest(selector) {
    const name = /^\[([\w-]+)\]$/u.exec(selector)?.[1];
    const fits = name ? this.getAttribute(name) !== null : this.tagName === selector.toUpperCase();
    return fits ? this : (this.parentNode?.closest(selector) ?? null);
  }

  find(predicate) {
    return this.findAll(predicate)[0] ?? null;
  }

  /** This node and everything under it, in document order, that `predicate` keeps. */
  findAll(predicate) {
    const found = predicate(this) ? [this] : [];
    for (const child of this.children) found.push(...child.findAll(predicate));
    return found;
  }

  byTag(tag) {
    return this.findAll((node) => node.tagName === tag.toUpperCase());
  }

  byClass(name) {
    const has = (node) => node.className.split(/\s+/u).includes(name);
    return this.findAll(has);
  }

  /** Elements whose own text is exactly `text`. */
  byText(text) {
    return this.findAll((node) => node.ownText === text);
  }
}

function textNode(data) {
  const node = new FakeNode("#text");
  node.ownText = data;
  Object.defineProperty(node, "data", {
    get: () => node.ownText,
    set: (words) => {
      node.ownText = words;
    },
  });
  node.appendData = (more) => {
    node.data += more;
  };
  return node;
}

/** An SVG node: as in a browser, its `className` cannot be written. */
class FakeSvg extends FakeNode {
  get className() {
    return super.className;
  }
}

/** A document with the makers that the views use. */
export function fakeDocument() {
  return {
    createElement: (tag) => new FakeNode(tag),
    createElementNS: (_ns, tag) => new FakeSvg(tag),
    createTextNode: (data) => textNode(String(data)),
  };
}

/** The first button or link under `root` that reads `label`. */
export function buttonNamed(root, label) {
  const named = (node) => CLICKABLE.has(node.tagName) && node.textContent.trim() === label;
  return root.find(named);
}

/** Everything under `root` as one line, a space between neighbours: what a person would read. */
export function read(root) {
  const words = [];
  const visit = (node) => {
    if (node.ownText) words.push(node.ownText);
    for (const child of node.children) visit(child);
  };
  visit(root);
  return words.join(" ").split(/\s+/u).filter(Boolean).join(" ");
}
