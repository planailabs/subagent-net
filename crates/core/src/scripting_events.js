// EventTarget, Event, CustomEvent, DOMException, AbortController and
// AbortSignal for scripts, as node has them (`AbortSignal.timeout` on the
// timers, so on the logged clock). What node's inspection shows is kept in
// a hidden `Symbol.for("zapcode.inspect")`.
const __view = Symbol.for("zapcode.inspect");
function __show(o, v) { Object.defineProperty(o, __view, { value: v, configurable: true, enumerable: false, writable: true }); }
const __domCodes = { IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5, NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9, InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15, TypeMismatchError: 17, SecurityError: 18, NetworkError: 19, AbortError: 20, URLMismatchError: 21, QuotaExceededError: 22, TimeoutError: 23, InvalidNodeTypeError: 24, DataCloneError: 25 };
var DOMException = class DOMException extends Error {
  #code;
  constructor(message, options) {
    super(message === undefined ? "" : String(message));
    const name = options !== null && typeof options === "object" ? (options.name === undefined ? "Error" : String(options.name)) : (options === undefined ? "Error" : String(options));
    if (options !== null && typeof options === "object" && "cause" in options) { Object.defineProperty(this, "cause", { value: options.cause, configurable: true, writable: true, enumerable: false }); }
    this.#code = __domCodes[name] || 0;
    Object.defineProperty(this, "name", { value: name, writable: true, configurable: true, enumerable: false });
  }
  get code() { return this.#code; }
  get [Symbol.toStringTag]() { return "DOMException"; }
};
let __eventKey = false;
var Event = class Event {
  #type; #cancelable; #bubbles; #composed; #defaultPrevented = false; #timeStamp; #target = null; #current = null; #phase = 0; #stop = false; #trusted = false; #dispatching = false;
  constructor(type, options) {
    if (arguments.length === 0) { throw new TypeError('The "type" argument must be specified'); }
    const o = options === undefined || options === null ? {} : options;
    this.#type = String(type);
    this.#cancelable = !!o.cancelable;
    this.#bubbles = !!o.bubbles;
    this.#composed = !!o.composed;
    this.#timeStamp = performance.now();
    if (__eventKey) { this.#trusted = true; __eventKey = false; }
    __show(this, { type: this.#type, defaultPrevented: false, cancelable: this.#cancelable, timeStamp: this.#timeStamp });
  }
  get type() { return this.#type; }
  get target() { return this.#target; }
  get currentTarget() { return this.#current; }
  get srcElement() { return this.#target; }
  get cancelable() { return this.#cancelable; }
  get bubbles() { return this.#bubbles; }
  get composed() { return this.#composed; }
  get defaultPrevented() { return this.#cancelable && this.#defaultPrevented; }
  get returnValue() { return !this.defaultPrevented; }
  get timeStamp() { return this.#timeStamp; }
  get eventPhase() { return this.#phase; }
  get isTrusted() { return this.#trusted; }
  get cancelBubble() { return this.#stop; }
  set cancelBubble(v) { if (v) { this.#stop = true; } }
  composedPath() { return this.#dispatching ? [this.#current] : []; }
  preventDefault() { if (this.#cancelable) { this.#defaultPrevented = true; this[__view].defaultPrevented = true; } }
  stopPropagation() { this.#stop = true; }
  stopImmediatePropagation() { this.#stop = true; __stopped.add(this); }
  get [Symbol.toStringTag]() { return "Event"; }
  static __begin(e, target) { e.#target = target; e.#current = target; e.#phase = 2; e.#dispatching = true; }
  static __end(e) { e.#current = null; e.#phase = 0; e.#dispatching = false; }
  static __isEvent(e) { return typeof e === "object" && e !== null && #type in e; }
};
const __stopped = new WeakSet();
for (const [k, v] of [["NONE", 0], ["CAPTURING_PHASE", 1], ["AT_TARGET", 2], ["BUBBLING_PHASE", 3]]) { Object.defineProperty(Event, k, { value: v, enumerable: true }); }
var CustomEvent = class CustomEvent extends Event {
  #detail;
  constructor(type, options) {
    if (arguments.length === 0) { throw new TypeError('The "type" argument must be specified'); }
    super(type, options);
    this.#detail = options !== undefined && options !== null && options.detail !== undefined ? options.detail : null;
  }
  get detail() { return this.#detail; }
  get [Symbol.toStringTag]() { return "CustomEvent"; }
};
function __argType(v) {
  if (v === null) { return "null"; }
  if (v === undefined) { return "undefined"; }
  if (typeof v === "function") { return "function " + v.name; }
  if (typeof v === "object") { return "an instance of " + (v.constructor && v.constructor.name ? v.constructor.name : "Object"); }
  let s = typeof v === "string" ? "'" + (v.length > 25 ? v.slice(0, 25) + "..." : v) + "'" : String(v);
  return "type " + typeof v + " (" + s + ")";
}
var EventTarget = class EventTarget {
  #listeners = new Map();
  constructor() { __show(this, {}); }
  addEventListener(type, listener, options) {
    if (listener === null || listener === undefined) { return; }
    if (typeof listener !== "function" && (typeof listener !== "object")) { throw new TypeError('The "listener" argument must be an instance of EventListener. Received ' + __argType(listener)); }
    const o = typeof options === "boolean" ? { capture: options } : (options || {});
    const capture = !!o.capture;
    type = String(type);
    if (o.signal !== undefined && o.signal.aborted) { return; }
    let list = this.#listeners.get(type);
    if (list === undefined) { list = []; this.#listeners.set(type, list); }
    if (list.some((l) => l.listener === listener && l.capture === capture)) { return; }
    const entry = { listener, capture, once: !!o.once, removed: false };
    list.push(entry);
    if (o.signal !== undefined) { o.signal.addEventListener("abort", () => this.removeEventListener(type, listener, { capture }), { once: true }); }
  }
  removeEventListener(type, listener, options) {
    const capture = typeof options === "boolean" ? options : !!(options && options.capture);
    const list = this.#listeners.get(String(type));
    if (list === undefined) { return; }
    const i = list.findIndex((l) => l.listener === listener && l.capture === capture);
    if (i >= 0) { list[i].removed = true; list.splice(i, 1); }
  }
  dispatchEvent(event) {
    if (!Event.__isEvent(event)) { throw new TypeError('The "event" argument must be an instance of Event. Received ' + __argType(event)); }
    const list = this.#listeners.get(event.type);
    Event.__begin(event, this);
    try {
      for (const l of list === undefined ? [] : list.slice()) {
        if (l.removed) { continue; }
        if (l.once) { this.removeEventListener(event.type, l.listener, { capture: l.capture }); }
        const f = l.listener;
        if (typeof f === "function") { f.call(this, event); } else if (typeof f.handleEvent === "function") { f.handleEvent(event); }
        if (__stopped.has(event)) { break; }
      }
    } finally { Event.__end(event); }
    return !event.defaultPrevented;
  }
  get [Symbol.toStringTag]() { return "EventTarget"; }
};
let __signalKey = false;
var AbortSignal = class AbortSignal extends EventTarget {
  #aborted = false; #reason = undefined; #onabort = null;
  constructor() {
    if (!__signalKey) { throw new TypeError("Illegal constructor"); }
    __signalKey = false;
    super();
    __show(this, { aborted: false });
  }
  get aborted() { return this.#aborted; }
  get reason() { return this.#reason; }
  get onabort() { return this.#onabort; }
  set onabort(f) {
    if (this.#onabort !== null) { this.removeEventListener("abort", this.#onabort); }
    this.#onabort = typeof f === "function" ? f : null;
    if (this.#onabort !== null) { this.addEventListener("abort", this.#onabort); }
  }
  throwIfAborted() { if (this.#aborted) { throw this.#reason; } }
  get [Symbol.toStringTag]() { return "AbortSignal"; }
  static __make() { __signalKey = true; return new AbortSignal(); }
  static __abort(s, reason) {
    if (s.#aborted) { return; }
    s.#aborted = true;
    s.#reason = reason === undefined ? new DOMException("This operation was aborted", "AbortError") : reason;
    s[__view].aborted = true;
    __eventKey = true;
    s.dispatchEvent(new Event("abort"));
  }
  static abort(reason) { const s = AbortSignal.__make(); AbortSignal.__abort(s, reason); return s; }
  static timeout(ms) {
    const n = Number(ms);
    if (typeof ms !== "number" || !Number.isFinite(n) || n < 0) { throw new RangeError('The value of "delay" is out of range. It must be >= 0 && <= 4294967295. Received ' + String(ms)); }
    const s = AbortSignal.__make();
    setTimeout(() => AbortSignal.__abort(s, new DOMException("The operation was aborted due to timeout", "TimeoutError")), n).unref();
    return s;
  }
  static any(signals) {
    const s = AbortSignal.__make();
    for (const x of signals) {
      if (x.aborted) { AbortSignal.__abort(s, x.reason); return s; }
    }
    for (const x of signals) { x.addEventListener("abort", () => AbortSignal.__abort(s, x.reason), { once: true }); }
    return s;
  }
};
var AbortController = class AbortController {
  #signal = AbortSignal.__make();
  constructor() { __show(this, { signal: this.#signal }); }
  get signal() { return this.#signal; }
  abort(reason) { AbortSignal.__abort(this.#signal, reason); }
  get [Symbol.toStringTag]() { return "AbortController"; }
};
