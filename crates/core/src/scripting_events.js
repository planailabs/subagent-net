// EventTarget, Event, CustomEvent, DOMException, AbortController,
// AbortSignal, `performance`'s classes and `navigator` for scripts, as node
// has them (`AbortSignal.timeout` on the timers, so on the logged clock):
// their prototypes' members in node's order, enumerable accessors and
// methods (WebIDL's), `Symbol.toStringTag` a data property, the constants,
// the names and lengths node's functions have, node's internal symbols
// (`Symbol(kEvents)` & co.) as their own properties, holding what node's
// hold, and node's own inspections (`[nodejs.util.inspect.custom]`, which
// the interpreter calls as node's `util.inspect` does). A `DOMException`'s
// name and message are kept where only its inspection and `String(e)` see
// them (`__hostView`). The helpers the classes share are the `__ev…`
// functions their static blocks make (they reach the private fields).
// node's errors: a code of their own, shown in the stack's first line.
function __nodeError(C, code, message) {
  return new (__codeError(code, C, true))(message);
}
const __custom = Symbol.for("nodejs.util.inspect.custom");
// node's own symbols.
const __kEvents = Symbol("kEvents"), __kMaxListeners = Symbol("events.maxEventTargetListeners"), __kMaxWarned = Symbol("events.maxEventTargetListenersWarned"), __kHandlers = Symbol("kHandlers");
const __kType = Symbol("type"), __kTarget = Symbol("kTarget"), __kDispatching = Symbol("kIsBeingDispatched"), __kPassive = Symbol("kInPassiveListener"), __kStop = Symbol("kStop"), __kDetail = Symbol("detail");
const __kAborted = Symbol("kAborted"), __kReason = Symbol("kReason"), __kComposite = Symbol("kComposite"), __kTimeout = Symbol("kTimeout"), __kSourceSignals = Symbol("kSourceSignals"), __kDependantSignals = Symbol("kDependantSignals");
const __kName = Symbol("PerformanceEntry.Name"), __kEntryType = Symbol("PerformanceEntry.EntryType"), __kStart = Symbol("PerformanceEntry.StartTime"), __kDuration = Symbol("PerformanceEntry.Duration"), __kEntryDetail = Symbol("kDetail"), __kPerformance = Symbol("performance");
const __kNewListener = Symbol("kNewListener"), __kRemoveListener = Symbol("kRemoveListener"), __kRemoveWeak = Symbol("kRemoveWeakListenerHelper"), __kHybrid = Symbol.for("nodejs.internal.kHybridDispatch"), __kCreateEvent = Symbol("kCreateEvent"), __kIsEventTarget = Symbol.for("nodejs.event_target");
const __kTransferable = Symbol("kMakeTransferable"), __kTransfer = Symbol("messaging_transfer_symbol"), __kTransferList = Symbol("messaging_transfer_list_symbol"), __kDeserialize = Symbol("messaging_deserialize_symbol"), __kClone = Symbol("messaging_clone_symbol");
// node's primordials' `SafeMap`, `SafeSet`, `SafeWeakRef`: their kind's
// methods on a prototype of their own, off the kind's chain.
// (0035) As node's `makeSafe`: the methods that make iterators its own
// (unnamed) functions, the kind's statics copied, both frozen.
function __makeSafe(unsafe, safe) {
  for (const k of Reflect.ownKeys(unsafe.prototype)) {
    if (k !== "constructor" && !Object.getOwnPropertyDescriptor(safe.prototype, k)) {
      const desc = Object.getOwnPropertyDescriptor(unsafe.prototype, k);
      if (typeof desc.value === "function" && desc.value.length === 0 && (k === Symbol.iterator || k === "entries" || k === "keys" || k === "values")) {
        const make = desc.value;
        desc.value = (0, function () { return Reflect.apply(make, this, []); });
      }
      Object.defineProperty(safe.prototype, k, desc);
    }
  }
  for (const k of Object.getOwnPropertySymbols(unsafe)) {
    if (!Object.getOwnPropertyDescriptor(safe, k)) { Object.defineProperty(safe, k, Object.getOwnPropertyDescriptor(unsafe, k)); }
  }
  Object.setPrototypeOf(safe.prototype, null);
  Object.freeze(safe.prototype);
  Object.freeze(safe);
  return safe;
}
const __SafeMap = __makeSafe(Map, class SafeMap extends Map { constructor(i = undefined) { super(i); } });
const __SafeSet = __makeSafe(Set, class SafeSet extends Set { constructor(i = undefined) { super(i); } });
const __SafeWeakRef = __makeSafe(WeakRef, class SafeWeakRef extends WeakRef { constructor(i = undefined) { super(i); } });
// What node's `customInspect` of a host's object gives.
function __customInspect(self, obj, depth, options, inspect) {
  if (depth < 0) { return self; }
  const opts = Object.assign({}, options, { depth: options.depth === null ? null : options.depth - 1 });
  return `${self.constructor.name} ${inspect(obj, opts)}`;
}
function __invalidThis(type) { return __nodeError(TypeError, "ERR_INVALID_THIS", 'Value of "this" must be of type ' + type); }
// WebIDL's attributes and operations are enumerable; the tag is data.
function __webidl(C, tag, names) {
  for (const k of names) { Object.defineProperty(C.prototype, k, { enumerable: true }); }
  Object.defineProperty(C.prototype, Symbol.toStringTag, { value: tag, writable: false, enumerable: false, configurable: true });
}
// (0035) A stand-in for one of node's sloppy (or native) functions: its own
// `arguments` and `caller`, `null`, as V8 has them.
function __sloppy(f) {
  for (const k of ["arguments", "caller"]) { Object.defineProperty(f, k, { value: null, writable: false, enumerable: false, configurable: false }); }
  return f;
}
function __constants(o, list) { for (const [k, v] of list) { Object.defineProperty(o, k, { value: v, enumerable: true, writable: false, configurable: false }); } }
const __domNames = [["IndexSizeError", "INDEX_SIZE_ERR"], ["DOMStringSizeError", "DOMSTRING_SIZE_ERR"], ["HierarchyRequestError", "HIERARCHY_REQUEST_ERR"], ["WrongDocumentError", "WRONG_DOCUMENT_ERR"], ["InvalidCharacterError", "INVALID_CHARACTER_ERR"], ["NoDataAllowedError", "NO_DATA_ALLOWED_ERR"], ["NoModificationAllowedError", "NO_MODIFICATION_ALLOWED_ERR"], ["NotFoundError", "NOT_FOUND_ERR"], ["NotSupportedError", "NOT_SUPPORTED_ERR"], ["InUseAttributeError", "INUSE_ATTRIBUTE_ERR"], ["InvalidStateError", "INVALID_STATE_ERR"], ["SyntaxError", "SYNTAX_ERR"], ["InvalidModificationError", "INVALID_MODIFICATION_ERR"], ["NamespaceError", "NAMESPACE_ERR"], ["InvalidAccessError", "INVALID_ACCESS_ERR"], ["ValidationError", "VALIDATION_ERR"], ["TypeMismatchError", "TYPE_MISMATCH_ERR"], ["SecurityError", "SECURITY_ERR"], ["NetworkError", "NETWORK_ERR"], ["AbortError", "ABORT_ERR"], ["URLMismatchError", "URL_MISMATCH_ERR"], ["QuotaExceededError", "QUOTA_EXCEEDED_ERR"], ["TimeoutError", "TIMEOUT_ERR"], ["InvalidNodeTypeError", "INVALID_NODE_TYPE_ERR"], ["DataCloneError", "DATA_CLONE_ERR"]];
const __domCodes = {};
for (let i = 0; i < __domNames.length; i++) { if (i !== 1 && i !== 5 && i !== 9 && i !== 15) { __domCodes[__domNames[i][0]] = i + 1; } }
// node's frames above the script's in an error's stack (at most ten in all).
function __nodeFrames(e, frames) {
  const s = e.stack;
  if (typeof s !== "string") { return; }
  const i = s.indexOf("\n    at ");
  const head = i < 0 ? s : s.slice(0, i);
  const rest = i < 0 ? [] : s.slice(i + 1).split("\n");
  e.stack = [head, ...frames.map((f) => "    at " + f), ...rest].slice(0, 11).join("\n");
}
let __domCallers = [];
function __domAt(callers, message, name) {
  __domCallers = callers;
  return new DOMException(message, name);
}
var DOMException = class DOMException extends Error {
  constructor(message = "", options = "Error") {
    super();
    delete this.message;
    const name = options !== null && typeof options === "object" ? (options.name === undefined ? "Error" : String(options.name)) : String(options);
    if (options !== null && typeof options === "object" && "cause" in options) { Object.defineProperty(this, "cause", { value: options.cause, configurable: true, writable: true, enumerable: false }); }
    __hostView(this, { name: name, message: String(message) });
    // node's own frames, first: its constructor's, and the caller's of
    // node's that made it (`AbortController.abort`).
    __nodeFrames(this, ["new DOMException (node:internal/per_context/domexception:76:18)", ...__domCallers]);
    __domCallers = [];
  }
  get name() { return __domView(this).name; }
  get message() { return __domView(this).message; }
  get code() { return __domCodes[__domView(this).name] || 0; }
  [__kClone]() {}
  [__kDeserialize](data) {}
};
// Its name and message (also of those the interpreter makes, `DataCloneError`).
function __domView(e) {
  const v = typeof e === "object" && e !== null ? __hostView(e) : undefined;
  if (v === undefined) { throw __invalidThis("DOMException"); }
  return v;
}
Object.setPrototypeOf(DOMException, Function.prototype);
__webidl(DOMException, "DOMException", ["name", "message", "code"]);
__constants(DOMException, __domNames.map(([, k], i) => [k, i + 1]));
__constants(DOMException.prototype, __domNames.map(([, k], i) => [k, i + 1]));
let __eventKey = false;
let __isEvent;
var Event = class Event {
  #cancelable = false; #bubbles = false; #composed = false; #defaultPrevented = false; #timeStamp; #propagationStopped = false; #trusted = false;
  constructor(type, options = undefined) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "type" argument must be specified'); }
    if (options !== undefined && options !== null && typeof options !== "object" && typeof options !== "function") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "options" argument must be of type object. Received ' + __argType(options)); }
    const { bubbles, cancelable, composed } = { ...options };
    this.#timeStamp = performance.now();
    this.#cancelable = !!cancelable;
    this.#bubbles = !!bubbles;
    this.#composed = !!composed;
    this[__kType] = `${type}`;
    if (__eventKey) { this.#trusted = true; __eventKey = false; }
    this[__kTarget] = null;
    this[__kDispatching] = false;
    this[__kPassive] = false;
  }
  initEvent(type, bubbles = false, cancelable = false) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "type" argument must be specified'); }
    if (this[__kDispatching]) { return; }
    this[__kType] = `${type}`;
    this.#bubbles = !!bubbles;
    this.#cancelable = !!cancelable;
  }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (!__isEvent(this)) { throw __invalidThis("Event"); }
    const name = this.constructor.name;
    if (depth < 0) { return name; }
    const opts = Object.assign({}, options, { depth: Number.isInteger(options.depth) ? options.depth - 1 : options.depth });
    return `${name} ${inspect({ type: this[__kType], defaultPrevented: this.#defaultPrevented, cancelable: this.#cancelable, timeStamp: this.#timeStamp }, opts)}`;
  }
  stopImmediatePropagation() { this[__kStop] = true; }
  preventDefault() { if (this.#cancelable && !this[__kPassive]) { this.#defaultPrevented = true; } }
  get target() { return this[__kTarget]; }
  get currentTarget() { return this[__kDispatching] ? this[__kTarget] : null; }
  get srcElement() { return this[__kTarget]; }
  get type() { return this[__kType]; }
  get cancelable() { return this.#cancelable; }
  get defaultPrevented() { return this.#cancelable && this.#defaultPrevented; }
  get timeStamp() { return this.#timeStamp; }
  composedPath() { return this[__kDispatching] ? [this[__kTarget]] : []; }
  get returnValue() { return !(this.#cancelable && this.#defaultPrevented); }
  set returnValue(v) { if (!v) { this.preventDefault(); } }
  get bubbles() { return this.#bubbles; }
  get composed() { return this.#composed; }
  get eventPhase() { return this[__kDispatching] ? Event.AT_TARGET : Event.NONE; }
  get cancelBubble() { return this.#propagationStopped; }
  set cancelBubble(v) { if (v) { this.#propagationStopped = true; } }
  stopPropagation() { this.#propagationStopped = true; }
  get isTrusted() { return this.#trusted; }
  static {
    __isEvent = (e) => typeof e === "object" && e !== null && #cancelable in e;
  }
};
__webidl(Event, "Event", ["initEvent", "stopImmediatePropagation", "preventDefault", "target", "currentTarget", "srcElement", "type", "cancelable", "defaultPrevented", "timeStamp", "composedPath", "returnValue", "bubbles", "composed", "eventPhase", "cancelBubble", "stopPropagation"]);
Object.defineProperty(Event.prototype, "isTrusted", { enumerable: true, configurable: false });
__constants(Event, [["NONE", 0], ["CAPTURING_PHASE", 1], ["AT_TARGET", 2], ["BUBBLING_PHASE", 3]]);
var CustomEvent = class CustomEvent extends Event {
  constructor(type, options = undefined) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "type" argument must be specified'); }
    super(type, options);
    this[__kDetail] = options?.detail ?? null;
  }
  get detail() { return this[__kDetail]; }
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
// A listener in its type's list, as node's.
const __kFlagOnce = 1, __kFlagCapture = 2, __kFlagPassive = 4, __kFlagNodeStyle = 8, __kFlagWeak = 16, __kFlagRemoved = 32, __kFlagResist = 64;
const __kWeakHandler = Symbol("kWeak"), __kResistStopPropagation = Symbol("kResistStopPropagation");
const __Listener = class Listener {
  constructor(eventTarget, eventType, previous, listener, once, capture, passive, isNodeStyleListener, weak, resistStopPropagation) {
    this.next = undefined;
    if (previous !== undefined) { previous.next = this; }
    this.previous = previous;
    this.listener = listener;
    let flags = 0;
    if (once) { flags |= __kFlagOnce; }
    if (capture) { flags |= __kFlagCapture; }
    if (passive) { flags |= __kFlagPassive; }
    if (isNodeStyleListener) { flags |= __kFlagNodeStyle; }
    if (weak) { flags |= __kFlagWeak; }
    if (resistStopPropagation) { flags |= __kFlagResist; }
    this.flags = flags;
    if (typeof listener === "function") {
      this.callback = listener;
      this.listener = listener;
    } else {
      this.callback = async (...args) => { if (listener.handleEvent) { await Reflect.apply(listener.handleEvent, listener, args); } };
      this.listener = listener;
    }
  }
  get once() { return Boolean(this.flags & __kFlagOnce); }
  get capture() { return Boolean(this.flags & __kFlagCapture); }
  get passive() { return Boolean(this.flags & __kFlagPassive); }
  get isNodeStyleListener() { return Boolean(this.flags & __kFlagNodeStyle); }
  get weak() { return Boolean(this.flags & __kFlagWeak); }
  get resistStopPropagation() { return Boolean(this.flags & __kFlagResist); }
  get removed() { return Boolean(this.flags & __kFlagRemoved); }
  set removed(value) { if (value) { this.flags |= __kFlagRemoved; } else { this.flags &= ~__kFlagRemoved; } }
  same(listener, capture) { return this.listener === listener && this.capture === capture; }
  remove() {
    if (this.previous !== undefined) { this.previous.next = this.next; }
    if (this.next !== undefined) { this.next.previous = this.previous; }
    this.removed = true;
  }
};
function __isEventTarget(o) { return o?.constructor?.[__kIsEventTarget] === true; }
function __validListener(listener) {
  if (typeof listener === "function" || typeof listener?.handleEvent === "function") { return true; }
  if (listener == null) { return false; }
  if (typeof listener === "object") { return true; }
  throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "listener" argument must be an instance of EventListener. Received ' + __argType(listener));
}
function __initEventTarget(self) {
  self[__kEvents] = new __SafeMap();
  self[__kMaxListeners] = 10;
  self[__kMaxWarned] = false;
  self[__kHandlers] = new __SafeMap();
}
var EventTarget = class EventTarget {
  static [__kIsEventTarget] = true;
  constructor() { __initEventTarget(this); }
  [__kNewListener](size, type, listener, once, capture, passive, weak) {}
  [__kRemoveListener](size, type, listener, capture) {}
  addEventListener(type, listener, options = {}) {
    if (!__isEventTarget(this)) { throw __invalidThis("EventTarget"); }
    if (arguments.length < 2) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "type" and "listener" arguments must be specified'); }
    if (typeof options === "boolean") { options = { capture: options }; }
    if (options === null) { options = {}; }
    if (typeof options !== "object" && typeof options !== "function") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "options" argument must be of type object. Received ' + __argType(options)); }
    const once = Boolean(options.once), capture = Boolean(options.capture), passive = Boolean(options.passive), signal = options.signal, weak = options[__kWeakHandler], resistStopPropagation = options[__kResistStopPropagation] ?? false;
    if (signal !== undefined && (signal === null || typeof signal !== "object" || !("aborted" in signal))) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "options.signal" property must be an instance of AbortSignal. Received ' + __argType(signal)); }
    if (!__validListener(listener)) { return; }
    type = String(type);
    if (signal) {
      if (signal.aborted) { return; }
      signal.addEventListener("abort", () => { this.removeEventListener(type, listener, options); }, { __proto__: null, once: true, [__kWeakHandler]: this, [__kResistStopPropagation]: true });
    }
    let root = this[__kEvents].get(type);
    if (root === undefined) {
      root = { size: 1, next: undefined, resistStopPropagation: Boolean(resistStopPropagation) };
      new __Listener(this, type, root, listener, once, capture, passive, false, weak, resistStopPropagation);
      this[__kNewListener](root.size, type, listener, once, capture, passive, weak);
      this[__kEvents].set(type, root);
      return;
    }
    let handler = root.next;
    let previous = root;
    while (handler !== undefined && !handler.same(listener, capture)) { previous = handler; handler = handler.next; }
    if (handler !== undefined) { return; }
    new __Listener(this, type, previous, listener, once, capture, passive, false, weak, resistStopPropagation);
    root.size++;
    root.resistStopPropagation ||= Boolean(resistStopPropagation);
    this[__kNewListener](root.size, type, listener, once, capture, passive, weak);
  }
  removeEventListener(type, listener, options = {}) {
    if (!__isEventTarget(this)) { throw __invalidThis("EventTarget"); }
    if (arguments.length < 2) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "type" and "listener" arguments must be specified'); }
    if (!__validListener(listener)) { return; }
    type = String(type);
    const capture = options?.capture === true;
    const root = this[__kEvents].get(type);
    if (root === undefined || root.next === undefined) { return; }
    let handler = root.next;
    while (handler !== undefined) {
      if (handler.same(listener, capture)) {
        handler.remove();
        root.size--;
        if (root.size === 0) { this[__kEvents].delete(type); }
        this[__kRemoveListener](root.size, type, listener, capture);
        break;
      }
      handler = handler.next;
    }
  }
  dispatchEvent(event) {
    if (!__isEventTarget(this)) { throw __invalidThis("EventTarget"); }
    if (arguments.length < 1) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "event" argument must be specified'); }
    if (!(event instanceof Event)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "event" argument must be an instance of Event. Received ' + __argType(event)); }
    if (event[__kDispatching]) { throw __nodeError(Error, "ERR_EVENT_RECURSION", 'The event "' + event.type + '" is already being dispatched'); }
    this[__kHybrid](event, event.type, event);
    return event.defaultPrevented !== true;
  }
  [__kHybrid](nodeValue, type, event) {
    const createEvent = () => {
      if (event === undefined) { event = this[__kCreateEvent](nodeValue, type); event[__kTarget] = this; event[__kDispatching] = true; }
      return event;
    };
    if (event !== undefined) { event[__kTarget] = this; event[__kDispatching] = true; }
    const root = this[__kEvents].get(type);
    if (root === undefined || root.next === undefined) {
      if (event !== undefined) { event[__kDispatching] = false; }
      return true;
    }
    let handler = root.next;
    let next;
    const go = () => handler !== undefined && (root.resistStopPropagation || handler.passive || event?.[__kStop] !== true);
    while (go()) {
      next = handler.next;
      if (handler.removed || (event?.[__kStop] === true && !handler.resistStopPropagation)) { handler = next; continue; }
      if (handler.once) {
        handler.remove();
        root.size--;
        const { listener, capture } = handler;
        this[__kRemoveListener](root.size, type, listener, capture);
      }
      try {
        const arg = handler.isNodeStyleListener ? nodeValue : createEvent();
        const callback = handler.callback;
        let result;
        if (callback) {
          if (handler.passive) { arg[__kPassive] = true; }
          result = Reflect.apply(callback, this, [arg]);
          if (handler.passive) { arg[__kPassive] = false; }
          if (!handler.isNodeStyleListener) { arg[__kDispatching] = false; }
        }
        if (result !== undefined && result !== null && typeof result.then === "function") { result.then(undefined, (err) => { queueMicrotask(() => { throw err; }); }); }
      } catch (err) {
        // As node's: an uncaught exception, once the dispatch is over.
        queueMicrotask(() => { throw err; });
      }
      handler = next;
    }
    if (event !== undefined) { event[__kDispatching] = false; }
  }
  [__kCreateEvent](nodeValue, type) { return new CustomEvent(type, { detail: nodeValue }); }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (!__isEventTarget(this)) { throw __invalidThis("EventTarget"); }
    const name = this.constructor.name;
    if (depth < 0) { return name; }
    const opts = Object.assign({}, options, { depth: Number.isInteger(options.depth) ? options.depth - 1 : options.depth });
    return `${name} ${inspect({}, opts)}`;
  }
};
Object.defineProperty(EventTarget.prototype, __kRemoveWeak, { value: { [__kRemoveWeak](type, listener) {} }[__kRemoveWeak], writable: true, enumerable: false, configurable: true });
for (const k of [__kHybrid, __kCreateEvent, __custom]) {
  const d = Object.getOwnPropertyDescriptor(EventTarget.prototype, k);
  delete EventTarget.prototype[k];
  Object.defineProperty(EventTarget.prototype, k, d);
}
__webidl(EventTarget, "EventTarget", ["addEventListener", "removeEventListener", "dispatchEvent"]);
let __signalKey = false;
function __abortSignal(signal, reason) {
  if (signal[__kAborted]) { return; }
  signal[__kAborted] = true;
  signal[__kReason] = reason;
  __eventKey = true;
  signal.dispatchEvent(new Event("abort"));
  signal[__kDependantSignals]?.forEach((s) => { const r = s.deref(); if (r) { __abortSignal(r, reason); } });
}
function __newSignal(init) { __signalKey = true; return new AbortSignal(init); }
var AbortSignal = class AbortSignal extends EventTarget {
  constructor(init = undefined) {
    if (!__signalKey) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __signalKey = false;
    super();
    this[__kMaxListeners] = 0;
    const { aborted = false, reason = undefined, composite = false } = init ?? {};
    this[__kAborted] = aborted;
    this[__kReason] = reason;
    this[__kComposite] = composite;
  }
  get aborted() { return !!this[__kAborted]; }
  get reason() { return this[__kReason]; }
  throwIfAborted() { if (this[__kAborted]) { throw this[__kReason]; } }
  get onabort() { return this[__kHandlers]?.get("abort")?.handler ?? null; }
  set onabort(value) {
    let wrapped = this[__kHandlers].get("abort");
    if (wrapped) {
      if (typeof wrapped.handler === "function") { this[__kEvents].get("abort").size--; }
      wrapped.handler = value;
      if (typeof wrapped.handler === "function") { this[__kEvents].get("abort").size++; }
    } else {
      wrapped = function eventHandler(...args) {
        if (typeof wrapped.handler !== "function") { return; }
        return Reflect.apply(wrapped.handler, this, args);
      };
      wrapped.handler = value;
      this.addEventListener("abort", wrapped);
    }
    this[__kHandlers].set("abort", wrapped);
  }
  static abort(reason = __domAt(["AbortSignal.abort (node:internal/abort_controller:231:14)"], "This operation was aborted", "AbortError")) { return __newSignal({ aborted: true, reason }); }
  static timeout(delay) {
    if (typeof delay !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "delay" argument must be of type number. Received ' + __argType(delay)); }
    if (!Number.isInteger(delay)) { throw __nodeError(RangeError, "ERR_OUT_OF_RANGE", 'The value of "delay" is out of range. It must be an integer. Received ' + String(delay)); }
    if (delay < 0 || delay > 4294967295) { throw __nodeError(RangeError, "ERR_OUT_OF_RANGE", 'The value of "delay" is out of range. It must be >= 0 && <= 4294967295. Received ' + String(delay)); }
    const s = __newSignal({});
    s[__kTimeout] = true;
    setTimeout(() => __abortSignal(s, __domAt(["Timeout._onTimeout (node:internal/abort_controller:155:9)", "listOnTimeout (node:internal/timers:585:17)", "process.processTimers (node:internal/timers:521:7)"], "The operation was aborted due to timeout", "TimeoutError")), delay).unref();
    return s;
  }
  static any(signals) {
    if (!Array.isArray(signals)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", "Value can not be converted to sequence."); }
    for (let i = 0; i < signals.length; i++) {
      if (!(signals[i] instanceof AbortSignal)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "signals[' + i + ']" argument must be an instance of AbortSignal. Received ' + __argType(signals[i])); }
    }
    const result = __newSignal({ composite: true });
    if (!signals.length) { return result; }
    const ref = new __SafeWeakRef(result);
    result[__kSourceSignals] = new __SafeSet();
    for (const signal of signals) {
      if (signal.aborted) { __abortSignal(result, signal.reason); return result; }
      signal[__kDependantSignals] ??= new __SafeSet();
      if (!signal[__kComposite]) {
        result[__kSourceSignals].add(new __SafeWeakRef(signal));
        signal[__kDependantSignals].add(ref);
      } else if (signal[__kSourceSignals]) {
        for (const source of signal[__kSourceSignals]) {
          const r = source.deref();
          if (!r) { continue; }
          result[__kSourceSignals].add(source);
          r[__kDependantSignals] ??= new __SafeSet();
          r[__kDependantSignals].add(ref);
        }
      }
    }
    return result;
  }
  [__custom](depth, options) {
    const inspect = arguments[2]; return __customInspect(this, { aborted: this.aborted }, depth, options, inspect); }
  [__kNewListener](size, type, listener, once, capture, passive, weak) {}
  [__kRemoveListener](size, type, listener, capture) {}
  [__kTransfer]() {}
  [__kTransferList]() {}
  [__kDeserialize](data) {}
};
__webidl(AbortSignal, "AbortSignal", ["aborted", "onabort"]);
var AbortController = class AbortController {
  #signal;
  constructor() { this.#signal = __newSignal(); }
  get signal() { this.#signal ??= __newSignal(); return this.#signal; }
  abort(reason = __domAt(["AbortController.abort (node:internal/abort_controller:504:18)"], "This operation was aborted", "AbortError")) { __abortSignal(this.#signal ??= __newSignal(), reason); }
  [__custom](depth, options) {
    const inspect = arguments[2]; return __customInspect(this, { signal: this.signal }, depth, options, inspect); }
  static [__kTransferable]() {}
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
  constructor() {
    if (!__perfKey) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __perfKey = false;
    const [name, type, start, duration] = __perfInit;
    this[__kName] = name; this[__kEntryType] = type; this[__kStart] = start; this[__kDuration] = duration;
  }
  get name() { return this[__kName]; }
  get entryType() { return this[__kEntryType]; }
  get startTime() { return this[__kStart]; }
  get duration() { return this[__kDuration]; }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (depth < 0) { return this; }
    const opts = { ...options, depth: options.depth == null ? null : options.depth - 1 };
    return `${this.constructor.name} ${inspect(this.toJSON(), opts)}`;
  }
  toJSON() { return { name: this[__kName], entryType: this[__kEntryType], startTime: this[__kStart], duration: this[__kDuration] }; }
};
__webidl(PerformanceEntry, "PerformanceEntry", ["name", "entryType", "startTime", "duration", "toJSON"]);
delete PerformanceEntry.prototype[Symbol.toStringTag];
let __perfInit = [];
function __perfDetail(d) { return d === undefined || d === null ? null : structuredClone(d); }
var PerformanceMark = class PerformanceMark extends PerformanceEntry {
  constructor(name, options = undefined) {
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "name" argument must be specified'); }
    const o = options === undefined || options === null ? {} : options;
    const start = o.startTime === undefined ? __perfNow() : Number(o.startTime);
    __perfKey = true;
    __perfInit = [String(name), "mark", start, 0];
    super();
    this[__kEntryDetail] = __perfDetail(o.detail);
  }
  get detail() { return this[__kEntryDetail]; }
  toJSON() { return { name: this.name, entryType: this.entryType, startTime: this.startTime, duration: this.duration, detail: this[__kEntryDetail] }; }
};
__webidl(PerformanceMark, "PerformanceMark", ["detail"]);
let __measureKey = false;
var PerformanceMeasure = class PerformanceMeasure extends PerformanceEntry {
  constructor() {
    if (!__measureKey) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __measureKey = false;
    const [name, , start, duration, detail] = __perfInit;
    __perfKey = true;
    super();
    this[__kEntryDetail] = detail;
  }
  get detail() { return this[__kEntryDetail]; }
  toJSON() { return { name: this.name, entryType: this.entryType, startTime: this.startTime, duration: this.duration, detail: this[__kEntryDetail] }; }
};
__webidl(PerformanceMeasure, "PerformanceMeasure", ["detail"]);
// (0035) As node's: its figures its own (getters named as node's), its
// prototype `PerformanceEntry.prototype`'s heir.
const __PerformanceNodeTiming = class PerformanceNodeTiming {
  constructor() {
    if (!__perfKey) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __perfKey = false;
    const zero = { get() { return 0; } }.get;
    Object.defineProperties(this, {
      name: { enumerable: true, configurable: true, value: "node" },
      entryType: { enumerable: true, configurable: true, value: "node" },
      startTime: { enumerable: true, configurable: true, value: 0 },
      duration: { enumerable: true, configurable: true, get: { now() { return __perfNow(); } }.now },
      nodeStart: { enumerable: true, configurable: true, get: zero },
      v8Start: { enumerable: true, configurable: true, get: { get() { return 0; } }.get },
      environment: { enumerable: true, configurable: true, get: { get() { return 0; } }.get },
      // -1 until the event loop has run (a timer's or immediate's turn), as node's.
      loopStart: { enumerable: true, configurable: true, get: { get() { return __loopStarted() ? 0 : -1; } }.get },
      loopExit: { enumerable: true, configurable: true, get: { get() { return -1; } }.get },
      bootstrapComplete: { enumerable: true, configurable: true, get: { get() { return 0; } }.get },
      idleTime: { enumerable: true, configurable: true, get: { loopIdleTime() { return 0; } }.loopIdleTime },
      uvMetricsInfo: { enumerable: true, configurable: true, get: { get() { return { loopCount: __loopStarted() ? 1 : 0, events: 0, eventsWaiting: 0 }; } }.get },
    });
  }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (depth < 0) { return this; }
    const opts = { ...options, depth: options.depth == null ? null : options.depth - 1 };
    return `PerformanceNodeTiming ${inspect(this.toJSON(), opts)}`;
  }
  toJSON() { return { name: "node", entryType: "node", startTime: 0, duration: this.duration, nodeStart: 0, v8Start: 0, bootstrapComplete: 0, environment: 0, loopStart: this.loopStart, loopExit: -1, idleTime: 0 }; }
};
Object.setPrototypeOf(__PerformanceNodeTiming.prototype, PerformanceEntry.prototype);
// The clock read.
function __perfNow() {
  return __perf.now();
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
  __perfNotify(e);
}
// node's `PerformanceObserver`: told of the marks and measures made, in a
// turn of its own (node's `setImmediate`); the run's other entries never
// come (no resources, no gc).
const __perfObservers = new Set();
let __perfPending = false;
function __perfNotify(e) {
  for (const o of __perfObservers) { o[__kMaybeBuffer](e); }
}
// (0035) node's `PerformanceObserver` and `PerformanceObserverEntryList`
// (its `internal/perf/observe`).
const __kMaybeBuffer = Symbol("kMaybeBuffer"), __kDispatch = Symbol("kDispatch"), __kPerfBuffer = Symbol("kBuffer"), __kSkipThrow = Symbol("kSkipThrow");
const __perfSupported = Object.freeze(["dns", "function", "gc", "http", "http2", "mark", "measure", "net", "resource"]);
const __perfPendings = new Set();
const __perfThis = (o, C) => { if (o === null || typeof o !== "object" || !(__kPerfBuffer in o)) { throw __nodeError(TypeError, "ERR_INVALID_THIS", `Value of "this" must be of type ${C}`); } };
function __perfQueuePending() {
  if (__perfPending) { return; }
  __perfPending = true;
  setImmediate(() => {
    __perfPending = false;
    const pendings = Array.from(__perfPendings.values());
    __perfPendings.clear();
    for (const pending of pendings) { pending[__kDispatch](); }
  });
}
var PerformanceObserverEntryList = class PerformanceObserverEntryList {
  constructor(skipThrowSymbol = undefined, entries = []) {
    if (skipThrowSymbol !== __kSkipThrow) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    this[__kPerfBuffer] = entries.sort((first, second) => first.startTime - second.startTime);
  }
  getEntries() { __perfThis(this, "PerformanceObserverEntryList"); return this[__kPerfBuffer].slice(); }
  getEntriesByType(type) {
    __perfThis(this, "PerformanceObserverEntryList");
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "type" argument must be specified'); }
    type = `${type}`;
    return this[__kPerfBuffer].filter((entry) => entry.entryType === type);
  }
  getEntriesByName(name, type = undefined) {
    __perfThis(this, "PerformanceObserverEntryList");
    if (arguments.length === 0) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "name" argument must be specified'); }
    name = `${name}`;
    if (type != null) { return this[__kPerfBuffer].filter((entry) => entry.name === name && entry.entryType === type); }
    return this[__kPerfBuffer].filter((entry) => entry.name === name);
  }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (depth < 0) { return this; }
    const opts = { ...options, depth: options.depth == null ? null : options.depth - 1 };
    return `PerformanceObserverEntryList ${inspect(this[__kPerfBuffer], opts)}`;
  }
};
__webidl(PerformanceObserverEntryList, "PerformanceObserverEntryList", ["getEntries", "getEntriesByType", "getEntriesByName"]);
var PerformanceObserver = class PerformanceObserver {
  #buffer = [];
  #entryTypes = new Set();
  #type;
  #callback;
  constructor(callback) {
    if (typeof callback !== "function") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "callback" argument must be of type function. Received ' + __argType(callback)); }
    this.#callback = callback;
  }
  observe(options = {}) {
    if (options === null || typeof options !== "object") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "options" argument must be of type object. Received ' + __argType(options)); }
    const { entryTypes, type, buffered } = { ...options };
    if (entryTypes === undefined && type === undefined) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "options.entryTypes" or "options.type" argument must be specified'); }
    if (entryTypes != null && type != null) { throw __nodeError(TypeError, "ERR_INVALID_ARG_VALUE", "The property 'options.entryTypes' options.entryTypes can not set with options.type together. Received " + __inspect(entryTypes)); }
    switch (this.#type) {
      case undefined:
        if (entryTypes !== undefined) { this.#type = 1; }
        if (type !== undefined) { this.#type = 0; }
        break;
      case 0:
        if (entryTypes !== undefined) { throw new DOMException("PerformanceObserver can not change to multiple observations", "InvalidModificationError"); }
        break;
      case 1:
        if (type !== undefined) { throw new DOMException("PerformanceObserver can not change to single observation", "InvalidModificationError"); }
        break;
    }
    if (this.#type === 1) {
      if (!Array.isArray(entryTypes)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "options.entryTypes" property must be an instance of string[]. Received ' + __argType(entryTypes)); }
      this.#entryTypes.clear();
      for (let n = 0; n < entryTypes.length; n++) { if (__perfSupported.includes(entryTypes[n])) { this.#entryTypes.add(entryTypes[n]); } }
    } else {
      if (!__perfSupported.includes(type)) { return; }
      this.#entryTypes.add(type);
      if (buffered) {
        for (const e of __perfEntries) { if (e.entryType === type) { this.#buffer.push(e); } }
        __perfPendings.add(this);
        if (__perfPendings.size) { __perfQueuePending(); }
      }
    }
    if (this.#entryTypes.size) { __perfObservers.add(this); } else { this.disconnect(); }
  }
  disconnect() {
    __perfObservers.delete(this);
    __perfPendings.delete(this);
    this.#buffer = [];
    this.#entryTypes.clear();
    this.#type = undefined;
  }
  takeRecords() {
    const list = this.#buffer;
    this.#buffer = [];
    return list;
  }
  static get supportedEntryTypes() { return __perfSupported; }
  [__kMaybeBuffer](entry) {
    if (!this.#entryTypes.has(entry.entryType)) { return; }
    this.#buffer.push(entry);
    __perfPendings.add(this);
    if (__perfPendings.size) { __perfQueuePending(); }
  }
  [__kDispatch]() {
    const entryList = new PerformanceObserverEntryList(__kSkipThrow, this.takeRecords());
    this.#callback(entryList, this);
  }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (depth < 0) { return this; }
    const opts = { ...options, depth: options.depth == null ? null : options.depth - 1 };
    return `PerformanceObserver ${inspect({ connected: __perfObservers.has(this), pending: __perfPendings.has(this), entryTypes: Array.from(this.#entryTypes), buffer: this.#buffer }, opts)}`;
  }
};
__webidl(PerformanceObserver, "PerformanceObserver", ["observe", "disconnect", "takeRecords"]);
// (0035) node's: none is ever made (a run fetches nothing).
var PerformanceResourceTiming = class PerformanceResourceTiming extends PerformanceEntry {
  constructor(skipThrowSymbol = undefined, name = undefined, type = undefined) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
  get name() { return __prtThis(); }
  get startTime() { return __prtThis(); }
  get duration() { return __prtThis(); }
  get initiatorType() { return __prtThis(); }
  get workerStart() { return __prtThis(); }
  get redirectStart() { return __prtThis(); }
  get redirectEnd() { return __prtThis(); }
  get fetchStart() { return __prtThis(); }
  get domainLookupStart() { return __prtThis(); }
  get domainLookupEnd() { return __prtThis(); }
  get connectStart() { return __prtThis(); }
  get connectEnd() { return __prtThis(); }
  get secureConnectionStart() { return __prtThis(); }
  get nextHopProtocol() { return __prtThis(); }
  get requestStart() { return __prtThis(); }
  get responseStart() { return __prtThis(); }
  get responseEnd() { return __prtThis(); }
  get encodedBodySize() { return __prtThis(); }
  get decodedBodySize() { return __prtThis(); }
  get transferSize() { return __prtThis(); }
  get deliveryType() { return __prtThis(); }
  get responseStatus() { return __prtThis(); }
  toJSON() { return __prtThis(); }
};
function __prtThis() { throw __nodeError(TypeError, "ERR_INVALID_THIS", 'Value of "this" must be of type PerformanceResourceTiming'); }
__webidl(PerformanceResourceTiming, "PerformanceResourceTiming", ["initiatorType", "workerStart", "redirectStart", "redirectEnd", "fetchStart", "domainLookupStart", "domainLookupEnd", "connectStart", "connectEnd", "secureConnectionStart", "nextHopProtocol", "requestStart", "responseStart", "responseEnd", "encodedBodySize", "decodedBodySize", "transferSize", "deliveryType", "responseStatus", "toJSON"]);
{ const d = Object.getOwnPropertyDescriptor(PerformanceResourceTiming.prototype, Symbol.toStringTag); delete PerformanceResourceTiming.prototype[Symbol.toStringTag]; Object.defineProperty(PerformanceResourceTiming.prototype, Symbol.toStringTag, { ...d, writable: false }); }

let __perfKeyMade = false;
var Performance = class Performance extends EventTarget {
  #onfull = null;
  constructor() {
    if (!__perfKeyMade) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __perfKeyMade = false;
    super();
    this[__kPerformance] = true;
  }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (depth < 0) { return this; }
    const opts = { ...options, depth: options.depth == null ? null : options.depth - 1 };
    return `Performance ${inspect({ nodeTiming: this.nodeTiming, timeOrigin: this.timeOrigin }, opts)}`;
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
  get onresourcetimingbufferfull() { return this.#onfull; }
  set onresourcetimingbufferfull(f) { this.#onfull = f; }
};
__webidl(Performance, "Performance", ["clearMarks", "clearMeasures", "clearResourceTimings", "getEntries", "getEntriesByName", "getEntriesByType", "mark", "measure", "now", "setResourceTimingBufferSize", "timeOrigin", "toJSON", "onresourcetimingbufferfull"]);
__perfKey = true;
Object.defineProperty(Performance.prototype, "nodeTiming", { value: new __PerformanceNodeTiming(), writable: true, enumerable: false, configurable: true });
// (0035) node's `function`s (their own prototypes).
const __perfFns = (() => {
function eventLoopUtilization(util1, util2) {
  const now = __perfNow();
  if (util1 === undefined) { return { idle: 0, active: now, utilization: now > 0 ? 1 : 0 }; }
  const a = util2 === undefined ? now - util1.active : util1.active - util2.active;
  return { idle: 0, active: a, utilization: a > 0 ? 1 : 0 };
}
function markResourceTiming(timingInfo, requestedUrl, initiatorType, global, cacheMode, bodyInfo, responseStatus, deliveryType = undefined) {}
function timerify(fn, options = {}) {
  if (typeof fn !== "function") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "fn" argument must be of type function. Received ' + __argType(fn)); }
  const timerified = function (...args) { return fn.apply(this, args); };
  Object.defineProperty(timerified, "name", { value: "timerified " + fn.name, configurable: true });
  Object.defineProperty(timerified, "length", { value: fn.length, configurable: true });
  return timerified;
}
return { eventLoopUtilization, markResourceTiming, timerify };
})();
for (const k of ["eventLoopUtilization", "markResourceTiming", "timerify"]) { Object.defineProperty(Performance.prototype, k, { value: __perfFns[k], writable: true, enumerable: false, configurable: true }); }
// In node's order: `nodeTiming` and the rest after `toJSON`.
for (const k of ["eventLoopUtilization", "nodeTiming", "markResourceTiming", "timerify", "onresourcetimingbufferfull"]) {
  const d = Object.getOwnPropertyDescriptor(Performance.prototype, k);
  delete Performance.prototype[k];
  Object.defineProperty(Performance.prototype, k, d);
}
__perfKeyMade = true;
performance = new Performance();
// `navigator` as node 22's: fixed, nothing of the machine's.
let __navKey = false;
const __navLanguages = Object.freeze(["en-US"]);
var Navigator = class Navigator {
  constructor() {
    if (!__navKey) { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
    __navKey = false;
  }
  get hardwareConcurrency() { return 1; }
  get language() { return "en-US"; }
  get languages() { return __navLanguages; }
  get userAgent() { return "Node.js/22"; }
  get platform() { return "Linux x86_64"; }
};
for (const k of ["hardwareConcurrency", "language", "languages", "userAgent", "platform"]) { Object.defineProperty(Navigator.prototype, k, { enumerable: true }); }
__navKey = true;
const __navigator = new Navigator();
var navigator = __navigator;
