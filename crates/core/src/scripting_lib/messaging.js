// The scripts' MessageChannel, MessagePort, MessageEvent and BroadcastChannel
// (the prelude's own JavaScript, as node 22's behave; node's are its C++'s),
// made when first used. One run is one thread: a port's messages are
// delivered on the event loop, in node's poll phase (after the timers that
// are due, before the immediates: `__poll`), cloned as `structuredClone`
// clones (`transfer` moves buffers and ports); a started port, and an open
// BroadcastChannel, keep the run going as they keep node's process
// (`__handles`), until closed or `unref()`ed.
const { codes: { ERR_INVALID_ARG_TYPE, ERR_INVALID_THIS, ERR_MISSING_ARGS } } = __internalErrors;
const kEventsSym = __kEvents;
const kHandlers = __kHandlers;
const kState = Symbol("kState");
const kCurrentlyReceivingPorts = Symbol.for("nodejs.internal.kCurrentlyReceivingPorts");
let making = false;
const nodeStyle = new WeakMap();

class MessageEvent extends Event {
  #data; #origin; #lastEventId; #source; #ports;
  constructor(type, options = undefined) {
    if (arguments.length === 0) { throw new ERR_MISSING_ARGS("type"); }
    super(type, options);
    const o = options ?? {};
    this.#data = o.data === undefined ? null : o.data;
    this.#origin = o.origin === undefined ? "" : `${o.origin}`;
    this.#lastEventId = o.lastEventId === undefined ? "" : `${o.lastEventId}`;
    this.#source = o.source === undefined ? null : o.source;
    this.#ports = o.ports === undefined ? [] : [...o.ports];
  }
  get data() { return this.#data; }
  get origin() { return this.#origin; }
  get lastEventId() { return this.#lastEventId; }
  get source() { return this.#source; }
  get ports() { return this.#ports; }
  initMessageEvent(type, bubbles = false, cancelable = false, data = null, origin = "", lastEventId = "", source = null, ports = []) {
    this.#data = data; this.#origin = `${origin}`; this.#lastEventId = `${lastEventId}`; this.#source = source; this.#ports = [...ports];
  }
}
for (const k of ["data", "origin", "lastEventId", "source", "ports", "initMessageEvent"]) { Object.defineProperty(MessageEvent.prototype, k, { enumerable: true }); }
// (0034) node's own tag.
Object.defineProperty(MessageEvent.prototype, Symbol.toStringTag, { value: "MessageEvent", configurable: true });

// What a channel's ends share.
function entangle(a, b) { a[kState].peer = b; b[kState].peer = a; }

function setRef(port, on) {
  const st = port[kState];
  const want = on && !st.closed;
  if (want !== st.refed) { st.refed = want; __handles(want ? 1 : -1); }
}

function messageListeners(port) { return port[kEventsSym].get("message")?.size ?? 0; }

function start(port) {
  const st = port[kState];
  if (st.closed || st.started) { return; }
  st.started = true;
  for (let i = 0; i < st.queue.length; i++) { __poll(deliver, port); }
}

function deliver(port) {
  const st = port[kState];
  if (st.closed && st.queue.length === 0) { return; }
  const m = st.queue.shift();
  if (m === undefined) { return; }
  port.dispatchEvent(new MessageEvent("message", { data: m.data, ports: m.ports }));
}

// The value cloned (its ports, those transferred, moved: new ends of their channels).
function cloneMessage(value, transfer) {
  const list = transfer === undefined ? [] : transfer;
  if (list !== null && typeof list === "object" && !Array.isArray(list) && typeof list[Symbol.iterator] !== "function") {
    return cloneMessage(value, list.transfer);
  }
  if (list === null || typeof list !== "object") { throw new ERR_INVALID_ARG_TYPE("transfer", "object", list); }
  const ports = [], others = [];
  for (const t of list) {
    if (t instanceof MessagePort) {
      if (t[kState].moved) { throw new DOMException("MessagePort in transfer list is already detached", "DataCloneError"); }
      ports.push(t);
    } else { others.push(t); }
  }
  const marks = new Map(ports.map((p, i) => [p, { __messagePort: i }]));
  const swap = (v, seen) => {
    if (v === null || typeof v !== "object") { return v; }
    if (v instanceof MessagePort) {
      if (!marks.has(v)) { throw new DOMException("Object that needs transfer was found in message but not listed in transferList", "DataCloneError"); }
      return marks.get(v);
    }
    if (seen.has(v)) { return seen.get(v); }
    if (Array.isArray(v)) { const out = []; seen.set(v, out); for (const x of v) { out.push(swap(x, seen)); } return out; }
    if (Object.getPrototypeOf(v) === Object.prototype) { const out = {}; seen.set(v, out); for (const k of Object.keys(v)) { out[k] = swap(v[k], seen); } return out; }
    return v;
  };
  const data = structuredClone(ports.length === 0 ? value : swap(value, new Map()), { transfer: others });
  const moved = ports.map((p) => {
    const q = newPort();
    const peer = p[kState].peer;
    p[kState].moved = true;
    p[kState].closed = true;
    setRef(p, false);
    q[kState].queue = p[kState].queue;
    p[kState].queue = [];
    if (peer !== undefined) { entangle(q, peer); }
    return q;
  });
  const back = (v) => {
    if (v === null || typeof v !== "object") { return v; }
    if (typeof v.__messagePort === "number" && Object.keys(v).length === 1) { return moved[v.__messagePort]; }
    if (Array.isArray(v)) { for (let i = 0; i < v.length; i++) { v[i] = back(v[i]); } return v; }
    if (Object.getPrototypeOf(v) === Object.prototype) { for (const k of Object.keys(v)) { v[k] = back(v[k]); } }
    return v;
  };
  return { data: ports.length === 0 ? data : back(data), ports: moved };
}

function newPort() {
  making = true;
  try { return new MessagePort(); } finally { making = false; }
}

function nodeListener(port, type, listener) {
  let byType = nodeStyle.get(listener);
  if (byType === undefined) { byType = new Map(); nodeStyle.set(listener, byType); }
  let w = byType.get(type);
  if (w === undefined) { w = (e) => Reflect.apply(listener, port, [type === "message" || type === "messageerror" ? e.data : e]); byType.set(type, w); }
  return w;
}

class SafeMap extends Map {}
Object.defineProperty(SafeMap.prototype, Symbol.toStringTag, { value: "SafeMap" });
class Listener { constructor() { this.listener = undefined; } }
const MirrorPort = { MessagePort: function () {} }.MessagePort;
Object.defineProperty(MirrorPort.prototype, Symbol.toStringTag, { value: "EventTarget" });

// node's `NodeEventTarget`: an EventEmitter's methods (a `message`
// listener of them gets the data).
// (0035) In node's order, enumerable, its statics.
const kIsNodeEventTarget = Symbol("kIsNodeEventTarget");
class NodeEventTarget extends EventTarget {
  static [kIsNodeEventTarget] = true;
  static defaultMaxListeners = 10;
  setMaxListeners(n) { return this; }
  getMaxListeners() { return 10; }
  eventNames() { return [...this[kEventsSym].keys()]; }
  listenerCount(type) { return this[kEventsSym].get(type)?.size ?? 0; }
  off(type, listener, options) { this.removeEventListener(type, nodeListener(this, type, listener), options); return this; }
  removeListener(type, listener, options) { return this.off(type, listener, options); }
  on(type, listener) { this.addEventListener(type, nodeListener(this, type, listener)); return this; }
  addListener(type, listener) { return this.on(type, listener); }
  emit(type, arg) { const e = new MessageEvent(type, { data: arg }); this.dispatchEvent(e); return true; }
  once(type, listener) { this.addEventListener(type, nodeListener(this, type, listener), { once: true }); return this; }
  removeAllListeners(type) {
    for (const t of type === undefined ? [...this[kEventsSym].keys()] : [type]) {
      if (t === "newListener" || t === "removeListener") { continue; }
      if (!this[kEventsSym].has(t)) { continue; }
      this[kEventsSym].delete(t);
      this[__kRemoveListener](0, t, undefined, false);
    }
    return this;
  }
}
for (const k of ["setMaxListeners", "getMaxListeners", "eventNames", "listenerCount", "off", "removeListener", "on", "addListener", "emit", "once", "removeAllListeners"]) { Object.defineProperty(NodeEventTarget.prototype, k, { enumerable: true }); }
// (0035) node's `MessagePort.prototype`'s internals (its C++'s and
// `internal/worker/io`'s): none called here.
const kCreateEvent = Symbol("kCreateEvent"), onInit = Symbol("oninit"), handleOnClose = Symbol("handle_onclose");
class MessagePort extends NodeEventTarget {
  constructor() {
    if (!making) { throw __nodeError(TypeError, "ERR_CONSTRUCT_CALL_INVALID", "Constructor cannot be called"); }
    super();
    this[kState] = { peer: undefined, queue: [], started: false, closed: false, refed: false, moved: false, unrefd: false };
    this[kCurrentlyReceivingPorts] = undefined;
    this.addEventListener("newListener", () => {});
    this.addEventListener("removeListener", () => {});
    // (0035) Its own, as node's `setupPortReferencing` sets them.
    Object.defineProperty(this, __kNewListener, { value: portNewListener, writable: true, enumerable: true, configurable: true });
    Object.defineProperty(this, __kRemoveListener, { value: portRemoveListener, writable: true, enumerable: true, configurable: true });
  }
  // (0034) node's lengths.
  postMessage(...args) {
    const [message, transfer] = args;
    if (!(this instanceof MessagePort)) { throw new ERR_INVALID_THIS("MessagePort"); }
    if (arguments.length === 0) { throw new ERR_MISSING_ARGS("message"); }
    const st = this[kState];
    const m = cloneMessage(message, transfer);
    const peer = st.peer;
    if (st.closed || peer === undefined || peer[kState].closed) { return; }
    peer[kState].queue.push(m);
    if (peer[kState].started) { __poll(deliver, peer); }
  }
  start() { start(this); }
  ref() { this[kState].unrefd = false; if (messageListeners(this) > 0 && this[kState].started) { setRef(this, true); } }
  unref() { this[kState].unrefd = true; setRef(this, false); }
  get onmessage() { return this[kHandlers]?.get("message")?.handler ?? null; }
  set onmessage(value) { setHandler(this, "message", value); }
  get onmessageerror() { return this[kHandlers]?.get("messageerror")?.handler ?? null; }
  set onmessageerror(value) { setHandler(this, "messageerror", value); }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (depth < 0) { return "[MessagePort [EventTarget]]"; }
    const m = new MirrorPort();
    m.active = !this[kState].closed;
    m.refed = this[kState].refed;
    const events = new SafeMap();
    for (const [k, root] of this[kEventsSym]) { const l = new Listener(); events.set(k, { size: root.size, next: l, resistStopPropagation: root.resistStopPropagation }); }
    m[Symbol("kEvents")] = events;
    m[Symbol("events.maxEventTargetListeners")] = 10;
    m[Symbol("events.maxEventTargetListenersWarned")] = false;
    const handlers = new SafeMap();
    for (const [k, v] of this[kHandlers] ?? []) { handlers.set(k, v); }
    m[Symbol("kHandlers")] = handlers;
    m[Symbol("kNewListener")] = (() => () => {})();
    m[Symbol("kRemoveListener")] = (() => () => {})();
    m[kCurrentlyReceivingPorts] = undefined;
    return inspect(m, { ...options, depth: options.depth == null ? null : depth, customInspect: false });
  }
}
const portNewListener = function (size, type, ...args) {
  if (type === "message" && this[kState] !== undefined) {
    start(this);
    if (!this[kState].unrefd) { setRef(this, true); }
  }
};
const portRemoveListener = function (size, type, ...args) {
  if (type === "message" && this[kState] !== undefined && messageListeners(this) === 0) { setRef(this, false); }
};
// (0035) node's own JavaScript (`function`s) for these.
Object.defineProperties(MessagePort.prototype, {
  hasRef: { value: function hasRef() { return this[kState].refed; }, writable: true, enumerable: true, configurable: true },
  close: { value: function close(callback) {
    const st = this[kState];
    if (st.closed) { return; }
    for (const p of [this, st.peer]) {
      if (p === undefined || p[kState].closed) { continue; }
      p[kState].closed = true;
      setRef(p, false);
      __poll((q) => q.dispatchEvent(new Event("close")), p);
    }
  }, writable: true, enumerable: true, configurable: true },
});
// `onmessage` & co.: one listener of the handler's (starting the port).
function setHandler(target, type, value) {
  let h = target[kHandlers];
  if (h === undefined) { h = new Map(); target[kHandlers] = h; }
  const old = h.get(type);
  if (old !== undefined) { target.removeEventListener(type, old.wrapped); h.delete(type); }
  if (typeof value === "function" || (typeof value === "object" && value !== null)) {
    const wrapped = function (e) { if (typeof value === "function") { return Reflect.apply(value, this, [e]); } return value.handleEvent(e); };
    h.set(type, { handler: value, wrapped });
    target.addEventListener(type, wrapped);
  }
}
// node's order of its members (`constructor` third), enumerable as its.
for (const k of ["postMessage", "start", "constructor", "ref", "unref", "hasRef", "onmessage", "onmessageerror", "close"]) {
  const d = Object.getOwnPropertyDescriptor(MessagePort.prototype, k);
  delete MessagePort.prototype[k];
  Object.defineProperty(MessagePort.prototype, k, { ...d, enumerable: k !== "constructor" });
}

class MessageChannel {
  constructor() {
    const port1 = newPort(), port2 = newPort();
    entangle(port1, port2);
    Object.defineProperty(this, "port1", { value: port1, enumerable: true, configurable: true, writable: true });
    Object.defineProperty(this, "port2", { value: port2, enumerable: true, configurable: true, writable: true });
  }
}

// BroadcastChannel: the run's channels of each name.
const channels = new Map();
const kName = Symbol("kName"), kOpen = Symbol("kHandle");
// (0036) node's own symbols of a channel, in its order (what it has there).
const kBcType = Symbol("kType"), kOnMessage = Symbol("kOnMessage"), kOnMessageError = Symbol("kOnMessageError");
function onMessageEvent(type, data) {}
class BroadcastChannel extends EventTarget {
  constructor(name) {
    if (arguments.length === 0) { throw new ERR_MISSING_ARGS("name"); }
    super();
    this[kBcType] = "BroadcastChannel";
    this[kName] = `${name}`;
    this[kOpen] = { refed: false };
    this[kOnMessage] = onMessageEvent.bind(this, "message");
    this[kOnMessageError] = onMessageEvent.bind(this, "messageerror");
    let set = channels.get(this[kName]);
    if (set === undefined) { set = new Set(); channels.set(this[kName], set); }
    set.add(this);
    this.ref();
  }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (!(this instanceof BroadcastChannel)) { throw new ERR_INVALID_THIS("BroadcastChannel"); }
    if (depth < 0) { return "BroadcastChannel"; }
    const opts = { ...options, depth: options.depth == null ? null : options.depth - 1 };
    return `BroadcastChannel ${inspect({ name: this[kName], active: this[kOpen] !== undefined }, opts)}`;
  }
  get name() { if (!(this instanceof BroadcastChannel)) { throw new ERR_INVALID_THIS("BroadcastChannel"); } return this[kName]; }
  close() {
    if (!(this instanceof BroadcastChannel)) { throw new ERR_INVALID_THIS("BroadcastChannel"); }
    if (this[kOpen] === undefined) { return; }
    this.unref();
    channels.get(this[kName])?.delete(this);
    this[kOpen] = undefined;
  }
  postMessage(message) {
    if (!(this instanceof BroadcastChannel)) { throw new ERR_INVALID_THIS("BroadcastChannel"); }
    if (arguments.length === 0) { throw new ERR_MISSING_ARGS("message"); }
    if (this[kOpen] === undefined) { throw new DOMException("BroadcastChannel is closed.", "InvalidStateError"); }
    for (const other of channels.get(this[kName]) ?? []) {
      if (other === this) { continue; }
      const data = structuredClone(message);
      __poll((c) => { if (c[kOpen] !== undefined) { c.dispatchEvent(new MessageEvent("message", { data })); } }, other);
    }
  }
  ref() { const h = this[kOpen]; if (h !== undefined && !h.refed) { h.refed = true; __handles(1); } return this; }
  unref() { const h = this[kOpen]; if (h !== undefined && h.refed) { h.refed = false; __handles(-1); } return this; }
  get onmessage() { return this[kHandlers]?.get("message")?.handler ?? null; }
  set onmessage(value) { setHandler(this, "message", value); }
  get onmessageerror() { return this[kHandlers]?.get("messageerror")?.handler ?? null; }
  set onmessageerror(value) { setHandler(this, "messageerror", value); }
}
for (const k of ["name", "close", "postMessage", "onmessage", "onmessageerror"]) { Object.defineProperty(BroadcastChannel.prototype, k, { enumerable: true }); }

// (0034) node's own inspection of a port: a function `inspect`, fixed
// ((0035) after node's internals of it).
{
  const f = MessagePort.prototype[__custom];
  delete MessagePort.prototype[__custom];
  Object.defineProperties(MessagePort.prototype, {
    [kCreateEvent]: { value: { [kCreateEvent]: function (data, type) { return new MessageEvent(type, { data }); } }[kCreateEvent], writable: false, enumerable: false, configurable: false },
    [onInit]: { value: function oninit() {}, writable: false, enumerable: true, configurable: false },
    [handleOnClose]: { value: function onclose() {}, writable: false, enumerable: false, configurable: false },
    [__custom]: { value: function inspect(...a) { return Reflect.apply(f, this, a); }, writable: false, enumerable: false, configurable: false },
  });
}
for (const C of [MessageEvent, BroadcastChannel]) { __nativeAll(C); }
// (0035) node's native functions (its C++'s), sloppy ones.
for (const C of [MessagePort, MessageChannel]) { __nativeAll(C, "function"); __sloppy(C); }
module.exports = { MessageChannel, MessagePort, MessageEvent, BroadcastChannel, kIncrementsPortRef: Symbol("kIncrementsPortRef") };
