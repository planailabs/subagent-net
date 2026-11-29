// EventTarget, Event, CustomEvent, DOMException, AbortController and
// AbortSignal for scripts, as node has them (`AbortSignal.timeout` on the
// timers, so on the logged clock): their prototypes' members in node's
// order, enumerable accessors and methods (WebIDL's), `Symbol.toStringTag`
// a data property, the constants, the names and lengths node's functions
// have. What node's inspection shows is kept in a hidden
// `Symbol.for("zapcode.inspect")` (a `DOMException`'s name and message too).
// The helpers the classes share are the `__ev…` functions their static
// blocks make (they reach the private fields).
// node's errors: a code of their own, shown in the stack's first line.
function __nodeError(C, code, message) {
  const e = new C(message);
  Object.defineProperty(e, "code", { value: code, enumerable: true, writable: true, configurable: true });
  e.stack = C.name + " [" + code + "]: " + message + e.stack.slice(e.stack.indexOf("\n") === -1 ? e.stack.length : e.stack.indexOf("\n"));
  return e;
}
const __view = Symbol.for("zapcode.inspect");
function __show(o, v) { Object.defineProperty(o, __view, { value: v, configurable: true, enumerable: false, writable: true }); }
// WebIDL's attributes and operations are enumerable; the tag is data.
function __webidl(C, tag, names) {
  for (const k of names) { Object.defineProperty(C.prototype, k, { enumerable: true }); }
  Object.defineProperty(C.prototype, Symbol.toStringTag, { value: tag, writable: false, enumerable: false, configurable: true });
}
function __constants(o, list) { for (const [k, v] of list) { Object.defineProperty(o, k, { value: v, enumerable: true, writable: false, configurable: false }); } }
const __domNames = [["IndexSizeError", "INDEX_SIZE_ERR"], ["DOMStringSizeError", "DOMSTRING_SIZE_ERR"], ["HierarchyRequestError", "HIERARCHY_REQUEST_ERR"], ["WrongDocumentError", "WRONG_DOCUMENT_ERR"], ["InvalidCharacterError", "INVALID_CHARACTER_ERR"], ["NoDataAllowedError", "NO_DATA_ALLOWED_ERR"], ["NoModificationAllowedError", "NO_MODIFICATION_ALLOWED_ERR"], ["NotFoundError", "NOT_FOUND_ERR"], ["NotSupportedError", "NOT_SUPPORTED_ERR"], ["InUseAttributeError", "INUSE_ATTRIBUTE_ERR"], ["InvalidStateError", "INVALID_STATE_ERR"], ["SyntaxError", "SYNTAX_ERR"], ["InvalidModificationError", "INVALID_MODIFICATION_ERR"], ["NamespaceError", "NAMESPACE_ERR"], ["InvalidAccessError", "INVALID_ACCESS_ERR"], ["ValidationError", "VALIDATION_ERR"], ["TypeMismatchError", "TYPE_MISMATCH_ERR"], ["SecurityError", "SECURITY_ERR"], ["NetworkError", "NETWORK_ERR"], ["AbortError", "ABORT_ERR"], ["URLMismatchError", "URL_MISMATCH_ERR"], ["QuotaExceededError", "QUOTA_EXCEEDED_ERR"], ["TimeoutError", "TIMEOUT_ERR"], ["InvalidNodeTypeError", "INVALID_NODE_TYPE_ERR"], ["DataCloneError", "DATA_CLONE_ERR"]];
const __domCodes = {};
for (let i = 0; i < __domNames.length; i++) { if (i !== 1 && i !== 5 && i !== 9 && i !== 15) { __domCodes[__domNames[i][0]] = i + 1; } }
var DOMException = class DOMException extends Error {
  #code;
  constructor(message = "", options = "Error") {
    super();
    delete this.message;
    const name = options !== null && typeof options === "object" ? (options.name === undefined ? "Error" : String(options.name)) : String(options);
    if (options !== null && typeof options === "object" && "cause" in options) { Object.defineProperty(this, "cause", { value: options.cause, configurable: true, writable: true, enumerable: false }); }
    this.#code = __domCodes[name] || 0;
    __show(this, { name: name, message: String(message) });
  }
  get name() { return this[__view].name; }
  get message() { return this[__view].message; }
  get code() { return this.#code; }
};
Object.setPrototypeOf(DOMException, Function.prototype);
__webidl(DOMException, "DOMException", ["name", "message", "code"]);
__constants(DOMException, __domNames.map(([, k], i) => [k, i + 1]));
__constants(DOMException.prototype, __domNames.map(([, k], i) => [k, i + 1]));
let __eventKey = false;
let __evBegin, __evEnd, __isEvent;
var Event = class Event {
  #type; #cancelable; #bubbles; #composed; #defaultPrevented = false; #timeStamp; #target = null; #current = null; #phase = 0; #stop = false; #trusted = false; #dispatching = false;
  constructor(type, options = undefined) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "type" argument must be specified'); }
    const o = options === undefined || options === null ? {} : options;
    this.#type = String(type);
    this.#cancelable = !!o.cancelable;
    this.#bubbles = !!o.bubbles;
    this.#composed = !!o.composed;
    this.#timeStamp = performance.now();
    if (__eventKey) { this.#trusted = true; __eventKey = false; }
    __show(this, { type: this.#type, defaultPrevented: false, cancelable: this.#cancelable, timeStamp: this.#timeStamp });
  }
  initEvent(type, bubbles = false, cancelable = false) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "type" argument must be specified'); }
    if (this.#dispatching) { return; }
    this.#type = String(type);
    this.#bubbles = !!bubbles;
    this.#cancelable = !!cancelable;
    this[__view].type = this.#type;
    this[__view].cancelable = this.#cancelable;
  }
  stopImmediatePropagation() { this.#stop = true; __stopped.add(this); }
  preventDefault() { if (this.#cancelable) { this.#defaultPrevented = true; this[__view].defaultPrevented = true; } }
  get target() { return this.#target; }
  get currentTarget() { return this.#current; }
  get srcElement() { return this.#target; }
  get type() { return this.#type; }
  get cancelable() { return this.#cancelable; }
  get defaultPrevented() { return this.#cancelable && this.#defaultPrevented; }
  get timeStamp() { return this.#timeStamp; }
  composedPath() { return this.#dispatching ? [this.#current] : []; }
  get returnValue() { return !this.defaultPrevented; }
  set returnValue(v) { if (!v) { this.preventDefault(); } }
  get bubbles() { return this.#bubbles; }
  get composed() { return this.#composed; }
  get eventPhase() { return this.#phase; }
  get cancelBubble() { return this.#stop; }
  set cancelBubble(v) { if (v) { this.#stop = true; } }
  stopPropagation() { this.#stop = true; }
  get isTrusted() { return this.#trusted; }
  static {
    __evBegin = (e, target) => { e.#target = target; e.#current = target; e.#phase = 2; e.#dispatching = true; };
    __evEnd = (e) => { e.#current = null; e.#phase = 0; e.#dispatching = false; };
    __isEvent = (e) => typeof e === "object" && e !== null && #type in e;
  }
};
const __stopped = new WeakSet();
__webidl(Event, "Event", ["initEvent", "stopImmediatePropagation", "preventDefault", "target", "currentTarget", "srcElement", "type", "cancelable", "defaultPrevented", "timeStamp", "composedPath", "returnValue", "bubbles", "composed", "eventPhase", "cancelBubble", "stopPropagation"]);
Object.defineProperty(Event.prototype, "isTrusted", { enumerable: true, configurable: false });
__constants(Event, [["NONE", 0], ["CAPTURING_PHASE", 1], ["AT_TARGET", 2], ["BUBBLING_PHASE", 3]]);
var CustomEvent = class CustomEvent extends Event {
  #detail;
  constructor(type, options = undefined) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "type" argument must be specified'); }
    super(type, options);
    this.#detail = options !== undefined && options !== null && options.detail !== undefined ? options.detail : null;
  }
  get detail() { return this.#detail; }
};
__webidl(CustomEvent, "CustomEvent", ["detail"]);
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
  addEventListener(type, listener, options = {}) {
    if (listener === null || listener === undefined) { return; }
    if (typeof listener !== "function" && (typeof listener !== "object")) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "listener" argument must be an instance of EventListener. Received ' + __argType(listener)); }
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
  removeEventListener(type, listener, options = {}) {
    const capture = typeof options === "boolean" ? options : !!(options && options.capture);
    const list = this.#listeners.get(String(type));
    if (list === undefined) { return; }
    const i = list.findIndex((l) => l.listener === listener && l.capture === capture);
    if (i >= 0) { list[i].removed = true; list.splice(i, 1); }
  }
  dispatchEvent(event) {
    if (!__isEvent(event)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "event" argument must be an instance of Event. Received ' + __argType(event)); }
    const list = this.#listeners.get(event.type);
    __evBegin(event, this);
    try {
      for (const l of list === undefined ? [] : list.slice()) {
        if (l.removed) { continue; }
        if (l.once) { this.removeEventListener(event.type, l.listener, { capture: l.capture }); }
        const f = l.listener;
        if (typeof f === "function") { f.call(this, event); } else if (typeof f.handleEvent === "function") { f.handleEvent(event); }
        if (__stopped.has(event)) { break; }
      }
    } finally { __evEnd(event); }
    return !event.defaultPrevented;
  }
};
__webidl(EventTarget, "EventTarget", ["addEventListener", "removeEventListener", "dispatchEvent"]);
let __signalKey = false;
let __sigMake, __sigAbort;
var AbortSignal = class AbortSignal extends EventTarget {
  #aborted = false; #reason = undefined; #onabort = null;
  constructor() {
    if (!__signalKey) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __signalKey = false;
    super();
    __show(this, { aborted: false });
  }
  get aborted() { return this.#aborted; }
  get reason() { return this.#reason; }
  throwIfAborted() { if (this.#aborted) { throw this.#reason; } }
  get onabort() { return this.#onabort; }
  set onabort(f) {
    if (this.#onabort !== null) { this.removeEventListener("abort", this.#onabort); }
    this.#onabort = typeof f === "function" ? f : null;
    if (this.#onabort !== null) { this.addEventListener("abort", this.#onabort); }
  }
  static abort(reason = undefined) { const s = __sigMake(); __sigAbort(s, reason); return s; }
  static timeout(delay) {
    const n = Number(delay);
    if (typeof delay !== "number" || !Number.isFinite(n) || n < 0) { throw __nodeError(RangeError, "ERR_OUT_OF_RANGE", 'The value of "delay" is out of range. It must be >= 0 && <= 4294967295. Received ' + String(delay)); }
    const s = __sigMake();
    setTimeout(() => __sigAbort(s, new DOMException("The operation was aborted due to timeout", "TimeoutError")), n).unref();
    return s;
  }
  static any(signals) {
    const s = __sigMake();
    for (const x of signals) {
      if (x.aborted) { __sigAbort(s, x.reason); return s; }
    }
    for (const x of signals) { x.addEventListener("abort", () => __sigAbort(s, x.reason), { once: true }); }
    return s;
  }
  static {
    __sigMake = () => { __signalKey = true; return new AbortSignal(); };
    __sigAbort = (s, reason) => {
      if (s.#aborted) { return; }
      s.#aborted = true;
      s.#reason = reason === undefined ? new DOMException("This operation was aborted", "AbortError") : reason;
      s[__view].aborted = true;
      __eventKey = true;
      s.dispatchEvent(new Event("abort"));
    };
  }
};
__webidl(AbortSignal, "AbortSignal", ["aborted", "onabort"]);
var AbortController = class AbortController {
  #signal = __sigMake();
  constructor() { __show(this, { signal: this.#signal }); }
  get signal() { return this.#signal; }
  abort(reason = undefined) { __sigAbort(this.#signal, reason); }
};
__webidl(AbortController, "AbortController", ["signal", "abort"]);
// `performance` as node has it, on the logged clock (the engine's
// `performance.now()` and `timeOrigin`, read only when asked for): marks
// and measures kept in its buffer, `timerify`, `eventLoopUtilization` (all
// the time active), `nodeTiming`.
const __perf = performance;
let __perfKey = false;
const __perfEntries = [];
var PerformanceEntry = class PerformanceEntry {
  #name; #type; #start; #duration;
  constructor() {
    if (!__perfKey) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __perfKey = false;
    const [name, type, start, duration] = __perfInit;
    this.#name = name; this.#type = type; this.#start = start; this.#duration = duration;
  }
  get name() { return this.#name; }
  get entryType() { return this.#type; }
  get startTime() { return this.#start; }
  get duration() { return this.#duration; }
  toJSON() { return { name: this.#name, entryType: this.#type, startTime: this.#start, duration: this.#duration }; }
};
__webidl(PerformanceEntry, "PerformanceEntry", ["name", "entryType", "startTime", "duration", "toJSON"]);
delete PerformanceEntry.prototype[Symbol.toStringTag];
let __perfInit = [];
function __perfDetail(d) { return d === undefined || d === null ? null : structuredClone(d); }
var PerformanceMark = class PerformanceMark extends PerformanceEntry {
  #detail;
  constructor(name, options = undefined) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "name" argument must be specified'); }
    const o = options === undefined || options === null ? {} : options;
    const start = o.startTime === undefined ? __perfNow() : Number(o.startTime);
    __perfKey = true;
    __perfInit = [String(name), "mark", start, 0];
    super();
    this.#detail = __perfDetail(o.detail);
    __show(this, { name: this.name, entryType: "mark", startTime: start, duration: 0, detail: this.#detail });
  }
  get detail() { return this.#detail; }
  toJSON() { return { name: this.name, entryType: this.entryType, startTime: this.startTime, duration: this.duration, detail: this.#detail }; }
};
__webidl(PerformanceMark, "PerformanceMark", ["detail"]);
let __measureKey = false;
var PerformanceMeasure = class PerformanceMeasure extends PerformanceEntry {
  #detail;
  constructor() {
    if (!__measureKey) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __measureKey = false;
    const [name, , start, duration, detail] = __perfInit;
    __perfKey = true;
    super();
    this.#detail = detail;
    __show(this, { name: name, entryType: "measure", startTime: start, duration: duration, detail: detail });
  }
  get detail() { return this.#detail; }
  toJSON() { return { name: this.name, entryType: this.entryType, startTime: this.startTime, duration: this.duration, detail: this.#detail }; }
};
__webidl(PerformanceMeasure, "PerformanceMeasure", ["detail"]);
var PerformanceNodeTiming = class PerformanceNodeTiming {
  constructor() {
    if (!__perfKey) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __perfKey = false;
    __show(this, { name: "node", entryType: "node", startTime: 0, duration: 0, nodeStart: 0, v8Start: 0, bootstrapComplete: 0, environment: 0, loopStart: 0, loopExit: -1, idleTime: 0 });
  }
  get name() { return "node"; }
  get entryType() { return "node"; }
  get startTime() { return 0; }
  get duration() { return __perfNow(); }
  get nodeStart() { return 0; }
  get v8Start() { return 0; }
  get environment() { return 0; }
  get bootstrapComplete() { return 0; }
  get idleTime() { return 0; }
  get loopStart() { return 0; }
  get loopExit() { return -1; }
  toJSON() { return { name: "node", entryType: "node", startTime: 0, duration: this.duration, nodeStart: 0, v8Start: 0, bootstrapComplete: 0, environment: 0, loopStart: 0, loopExit: -1, idleTime: 0 }; }
};
__webidl(PerformanceNodeTiming, "PerformanceNodeTiming", ["name", "entryType", "startTime", "duration", "nodeStart", "v8Start", "environment", "bootstrapComplete", "idleTime", "loopStart", "loopExit"]);
// The clock read (what node's inspection of `performance` shows then too).
function __perfNow() {
  const t = __perf.now();
  const timing = Performance.prototype.nodeTiming;
  timing[__view].duration = t;
  performance[__view].timeOrigin = __perf.timeOrigin;
  return t;
}
function __perfTime(v, what) {
  if (typeof v === "number") { return v; }
  for (let i = __perfEntries.length - 1; i >= 0; i--) {
    if (__perfEntries[i].entryType === "mark" && __perfEntries[i].name === v) { return __perfEntries[i].startTime; }
  }
  throw new DOMException('The "' + String(v) + '" performance mark has not been set', "SyntaxError");
}
function __perfAdd(e) {
  let i = __perfEntries.length;
  while (i > 0 && __perfEntries[i - 1].startTime > e.startTime) { i--; }
  __perfEntries.splice(i, 0, e);
}
let __perfKeyMade = false;
var Performance = class Performance extends EventTarget {
  #onfull = null;
  constructor() {
    if (!__perfKeyMade) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __perfKeyMade = false;
    super();
    __show(this, { nodeTiming: Performance.prototype.nodeTiming });
  }
  clearMarks(name = undefined) { for (let i = __perfEntries.length - 1; i >= 0; i--) { if (__perfEntries[i].entryType === "mark" && (name === undefined || __perfEntries[i].name === String(name))) { __perfEntries.splice(i, 1); } } }
  clearMeasures(name = undefined) { for (let i = __perfEntries.length - 1; i >= 0; i--) { if (__perfEntries[i].entryType === "measure" && (name === undefined || __perfEntries[i].name === String(name))) { __perfEntries.splice(i, 1); } } }
  clearResourceTimings(name = undefined) {}
  getEntries() { return __perfEntries.slice(); }
  getEntriesByName(name, type = undefined) { return __perfEntries.filter((e) => e.name === String(name) && (type === undefined || e.entryType === String(type))); }
  getEntriesByType(type) { return __perfEntries.filter((e) => e.entryType === String(type)); }
  mark(name, options = undefined) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "name" argument must be specified'); }
    const m = new PerformanceMark(name, options);
    __perfAdd(m);
    return m;
  }
  measure(name, startOrMeasureOptions = undefined, endMark = undefined) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "name" argument must be specified'); }
    let start, end, detail = null;
    const o = startOrMeasureOptions;
    if (o !== null && typeof o === "object") {
      if (o.start !== undefined && o.end !== undefined && o.duration !== undefined) { throw __nodeError(TypeError, "ERR_PERFORMANCE_MEASURE_INVALID_OPTIONS", "Must not have options.start, options.end, and options.duration specified"); }
      detail = __perfDetail(o.detail);
      const s = o.start === undefined ? undefined : __perfTime(o.start);
      const e = o.end === undefined ? undefined : __perfTime(o.end);
      if (s !== undefined && e !== undefined) { start = s; end = e; }
      else if (s !== undefined) { start = s; end = o.duration !== undefined ? s + Number(o.duration) : __perfNow(); }
      else if (e !== undefined) { end = e; start = o.duration !== undefined ? e - Number(o.duration) : 0; }
      else { start = 0; end = o.duration !== undefined ? Number(o.duration) : __perfNow(); }
    } else {
      start = o === undefined ? 0 : __perfTime(o);
      end = endMark === undefined ? __perfNow() : __perfTime(endMark);
    }
    __measureKey = true;
    __perfInit = [String(name), "measure", start, end - start, detail];
    const m = new PerformanceMeasure();
    __perfAdd(m);
    return m;
  }
  now() { return __perfNow(); }
  setResourceTimingBufferSize(maxSize) {}
  get timeOrigin() { __perfNow(); return __perf.timeOrigin; }
  toJSON() { return { nodeTiming: this.nodeTiming, timeOrigin: this.timeOrigin, eventLoopUtilization: this.eventLoopUtilization() }; }
  eventLoopUtilization(util1, util2) {
    const now = __perfNow();
    if (util1 === undefined) { return { idle: 0, active: now, utilization: now > 0 ? 1 : 0 }; }
    const a = util2 === undefined ? now - util1.active : util1.active - util2.active;
    return { idle: 0, active: a, utilization: a > 0 ? 1 : 0 };
  }
  markResourceTiming(timingInfo, requestedUrl, initiatorType, global, cacheMode, bodyInfo, responseStatus, deliveryType = undefined) {}
  timerify(fn, options = {}) {
    if (typeof fn !== "function") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "fn" argument must be of type function. Received ' + __argType(fn)); }
    const timerified = function (...args) { return fn.apply(this, args); };
    Object.defineProperty(timerified, "name", { value: "timerified " + fn.name, configurable: true });
    Object.defineProperty(timerified, "length", { value: fn.length, configurable: true });
    return timerified;
  }
  get onresourcetimingbufferfull() { return this.#onfull; }
  set onresourcetimingbufferfull(f) { this.#onfull = f; }
};
__webidl(Performance, "Performance", ["clearMarks", "clearMeasures", "clearResourceTimings", "getEntries", "getEntriesByName", "getEntriesByType", "mark", "measure", "now", "setResourceTimingBufferSize", "timeOrigin", "toJSON", "onresourcetimingbufferfull"]);
__perfKey = true;
Object.defineProperty(Performance.prototype, "nodeTiming", { value: new PerformanceNodeTiming(), writable: true, enumerable: false, configurable: true });
for (const k of ["eventLoopUtilization", "markResourceTiming", "timerify"]) { Object.defineProperty(Performance.prototype, k, { enumerable: false }); }
// In node's order: `nodeTiming` and the rest after `toJSON`.
for (const k of ["eventLoopUtilization", "nodeTiming", "markResourceTiming", "timerify", "onresourcetimingbufferfull"]) {
  const d = Object.getOwnPropertyDescriptor(Performance.prototype, k);
  delete Performance.prototype[k];
  Object.defineProperty(Performance.prototype, k, d);
}
__perfKeyMade = true;
performance = new Performance();
