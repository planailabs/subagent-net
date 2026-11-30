// `process`, a fixed and safe one: node 22's figures (`version`, `versions`,
// `platform` 'linux', `arch` 'x64', `pid` 1), an empty `env` of the run's own,
// `argv` ['node', 'script'], `cwd()` '/', the clock the logged one (`hrtime`,
// `uptime`), `nextTick` in node's turns (the interpreter's tick queue:
// `__nextTick`), `emitWarning` printed as node prints it, node's
// EventEmitter (`on`, `once`, `off`, `emit`, …) with `beforeExit` and `exit`
// emitted at the run's end, and `exit(code)` ending the run (`__exit`).
// Nothing of the host's: no signals, no other processes, no file system.
const __kCapture = Symbol("kCapture"), __kShapeMode = Symbol("shapeMode"), __kRejection = Symbol.for("nodejs.rejection"), __kErrorMonitor = Symbol("events.errorMonitor");
function __checkListener(listener) {
  if (typeof listener !== "function") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "listener" argument must be of type function. Received ' + __argType(listener)); }
}
function __onceWrapper(...args) {
  if (!this.fired) {
    this.target.removeListener(this.type, this.wrapFn);
    this.fired = true;
    return this.listener.apply(this.target, args);
  }
}
function __onceWrap(target, type, listener) {
  const state = { fired: false, wrapFn: undefined, target, type, listener };
  const wrapped = __onceWrapper.bind(state);
  wrapped.listener = listener;
  state.wrapFn = wrapped;
  return wrapped;
}
function __addListener(target, type, listener, prepend) {
  __checkListener(listener);
  let events = target._events;
  if (events === undefined) {
    events = target._events = { __proto__: null };
    target._eventsCount = 0;
  } else {
    if (events.newListener !== undefined) {
      target.emit("newListener", type, listener.listener ? listener.listener : listener);
      events = target._events;
    }
  }
  let existing = events[type];
  if (existing === undefined) {
    events[type] = listener;
    ++target._eventsCount;
  } else {
    if (typeof existing === "function") {
      existing = events[type] = prepend ? [listener, existing] : [existing, listener];
    } else if (prepend) {
      existing.unshift(listener);
    } else {
      existing.push(listener);
    }
    const m = target.getMaxListeners();
    if (m > 0 && existing.length > m && !existing.warned) {
      existing.warned = true;
      const w = new Error(`Possible EventEmitter memory leak detected. ${existing.length} ${String(type)} listeners added to ${__inspect(target, -1)}. MaxListeners is ${m}. Use emitter.setMaxListeners() to increase limit`);
      w.name = "MaxListenersExceededWarning";
      w.emitter = target;
      w.type = type;
      w.count = existing.length;
      process.emitWarning(w);
    }
  }
  return target;
}
function __listeners(target, type, unwrap) {
  const events = target._events;
  if (events === undefined) { return []; }
  const l = events[type];
  if (l === undefined) { return []; }
  if (typeof l === "function") { return unwrap ? [l.listener || l] : [l]; }
  return unwrap ? l.map((x) => x.listener || x) : l.slice();
}
var __EventEmitter = function EventEmitter(opts) {
  if (this._events === undefined || this._events === Object.getPrototypeOf(this)._events) {
    this._events = { __proto__: null };
    this._eventsCount = 0;
    this[__kShapeMode] = false;
  } else {
    this[__kShapeMode] = true;
  }
  this._maxListeners = this._maxListeners || undefined;
  this[__kCapture] = opts?.captureRejections ? Boolean(opts.captureRejections) : __EventEmitter.prototype[__kCapture];
};
// node's `defaultMaxListeners` (`EventEmitter.defaultMaxListeners`, node's
// accessor, is the events module's).
let __defaultMaxListeners = 10;
__EventEmitter.prototype._events = undefined;
__EventEmitter.prototype._eventsCount = 0;
__EventEmitter.prototype._maxListeners = undefined;
Object.assign(__EventEmitter.prototype, {
  setMaxListeners: function setMaxListeners(n) {
    if (typeof n !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "setMaxListeners" argument must be of type number. Received ' + __argType(n)); }
    if (n < 0 || Number.isNaN(n)) { throw __nodeError(RangeError, "ERR_OUT_OF_RANGE", 'The value of "setMaxListeners" is out of range. It must be >= 0. Received ' + __inspect(n)); }
    this._maxListeners = n;
    return this;
  },
  getMaxListeners: function getMaxListeners() { return this._maxListeners === undefined ? __defaultMaxListeners : this._maxListeners; },
  emit: function emit(type, ...args) {
    const events = this._events;
    if (type === "error" && events !== undefined && events[__kErrorMonitor] !== undefined) { this.emit(__kErrorMonitor, ...args); }
    if (type === "error" && (events === undefined || events.error === undefined)) {
      const er = args[0];
      if (er instanceof Error) { throw er; }
      const err = __nodeError(Error, "ERR_UNHANDLED_ERROR", "Unhandled error. (" + __inspect(er) + ")");
      err.context = er;
      throw err;
    }
    if (events === undefined) { return false; }
    const handler = events[type];
    if (handler === undefined) { return false; }
    if (typeof handler === "function") {
      handler.apply(this, args);
    } else {
      for (const l of handler.slice()) { l.apply(this, args); }
    }
    return true;
  },
  addListener: function addListener(type, listener) { return __addListener(this, type, listener, false); },
  on: function on(type, listener) { return __addListener(this, type, listener, false); },
  prependListener: function prependListener(type, listener) { return __addListener(this, type, listener, true); },
  once: function once(type, listener) { __checkListener(listener); this.on(type, __onceWrap(this, type, listener)); return this; },
  prependOnceListener: function prependOnceListener(type, listener) { __checkListener(listener); this.prependListener(type, __onceWrap(this, type, listener)); return this; },
  removeListener: function removeListener(type, listener) {
    __checkListener(listener);
    const events = this._events;
    if (events === undefined) { return this; }
    const list = events[type];
    if (list === undefined) { return this; }
    if (list === listener || list.listener === listener) {
      this._eventsCount -= 1;
      if (this._eventsCount === 0) { this._events = { __proto__: null }; } else { delete events[type]; }
      if (events.removeListener !== undefined) { this.emit("removeListener", type, list.listener || listener); }
    } else if (typeof list !== "function") {
      let position = -1;
      for (let i = list.length - 1; i >= 0; i--) {
        if (list[i] === listener || list[i].listener === listener) { position = i; break; }
      }
      if (position < 0) { return this; }
      if (position === 0) { list.shift(); } else { list.splice(position, 1); }
      if (list.length === 1) { events[type] = list[0]; }
      if (events.removeListener !== undefined) { this.emit("removeListener", type, listener); }
    }
    return this;
  },
  off: function off(type, listener) { return this.removeListener(type, listener); },
  removeAllListeners: function removeAllListeners(type) {
    const events = this._events;
    if (events === undefined) { return this; }
    if (arguments.length === 0) {
      for (const key of Reflect.ownKeys(events)) { if (key !== "removeListener") { this.removeAllListeners(key); } }
      this.removeAllListeners("removeListener");
      this._events = { __proto__: null };
      this._eventsCount = 0;
      return this;
    }
    const l = events[type];
    if (typeof l === "function") { this.removeListener(type, l); } else if (l !== undefined) { for (let i = l.length - 1; i >= 0; i--) { this.removeListener(type, l[i]); } }
    return this;
  },
  listeners: function listeners(type) { return __listeners(this, type, true); },
  rawListeners: function rawListeners(type) { return __listeners(this, type, false); },
  listenerCount: function listenerCount(type, listener) {
    const events = this._events;
    if (events === undefined) { return 0; }
    const l = events[type];
    if (typeof l === "function") { return listener == null || l === listener || l.listener === listener ? 1 : 0; }
    if (l === undefined) { return 0; }
    return listener == null ? l.length : l.filter((x) => x === listener || x.listener === listener).length;
  },
  eventNames: function eventNames() { return this._eventsCount > 0 ? Reflect.ownKeys(this._events) : []; },
});
Object.defineProperty(__EventEmitter.prototype, __kCapture, { value: false, writable: true, enumerable: false, configurable: false });
// (0034) As node's: `on` is `addListener`, `off` is `removeListener`, the
// members enumerable (assigned).
__EventEmitter.prototype.on = __EventEmitter.prototype.addListener;
__EventEmitter.prototype.off = __EventEmitter.prototype.removeListener;
// (0035) `process.stdout`, `stderr` and `stdin`: node's streams (its
// `Writable` and `Readable`, made when first asked for: a run that doesn't
// touch them loads no stream), pipes as node's are for a pipe: what is
// written to stdout and stderr goes to the run's console, stdin has nothing
// in it (it ends in the poll phase, as a pipe's end comes).
let __stdout, __stderr, __stdin;
const __stdioDestroy = function dummyDestroy(err, cb) {
  cb(err);
  this._undestroy();
  if (!this._writableState.emitClose) { process.nextTick(() => { this.emit("close"); }); }
};
function __stdioWritable(fd) {
  const { Writable } = __nodeRequire("stream");
  const stream = new Writable({
    decodeStrings: false,
    write(chunk, encoding, cb) { __write(typeof chunk === "string" ? chunk : new TextDecoder().decode(chunk)); cb(); },
  });
  stream.fd = fd;
  stream._type = "pipe";
  stream._isStdio = true;
  stream.destroySoon = stream.destroy;
  stream._destroy = __stdioDestroy;
  return stream;
}
function __stdioReadable() {
  const { Readable } = __nodeRequire("stream");
  let ended = false;
  // (Its handle closed after its end in the loop's turn of closes, as a pipe's.)
  const stream = new Readable({ highWaterMark: 65536, read(size) { if (!ended) { ended = true; __poll(() => this.push(null)); } }, destroy(err, cb) { setImmediate(() => cb(err)); } });
  stream.fd = 0;
  stream._type = "pipe";
  return stream;
}
// (0035) node's figures of itself (`process.config`, `moduleLoadList`,
// `allowedNodeEnvironmentFlags`): their module loaded when first used
// (`config` and `moduleLoadList` are data, so they are filled when first
// looked at through a stand-in of themselves no script tells apart).
function __lazyFixed(name, target) {
  const fixed = () => __nodeRequire("internal/process/fixed");
  if (target === undefined) { return fixed()[name](); }
  let filled = false;
  const fill = () => {
    if (!filled) {
      filled = true;
      const v = fixed()[name];
      // (0036) `config` frozen, as node's (its members are, by the module).
      if (Array.isArray(target)) { for (const x of v) { target.push(x); } } else { Object.freeze(Object.assign(target, v)); }
    }
    return target;
  };
  const handler = {};
  for (const trap of ["getPrototypeOf", "setPrototypeOf", "isExtensible", "preventExtensions", "getOwnPropertyDescriptor", "defineProperty", "has", "get", "set", "deleteProperty", "ownKeys"]) {
    handler[trap] = (t, ...args) => Reflect[trap](fill(), ...args);
  }
  // (0036) Shown filled (its view: what fills it, which `util.inspect` calls).
  const stand = new Proxy(target, handler);
  __hostView(stand, fill);
  return stand;
}
// (0035) node's `process.finalization` (its own code).
function __finalization() { return __nodeRequire("internal/process/finalization").createFinalization(); }
// (0035) `process.setUncaughtExceptionCaptureCallback`'s.
let __captureCallback = () => null;
let __warnedHelper = false;
const __onWarning = function onWarning(warning) {
  if (!(warning instanceof Error)) { return; }
  let msg = `(node:${process.pid}) `;
  if (warning.code) { msg += `[${warning.code}] `; }
  msg += typeof warning.toString === "function" ? `${warning.toString()}` : Error.prototype.toString.call(warning);
  if (typeof warning.detail === "string") { msg += `\n${warning.detail}`; }
  if (!__warnedHelper) {
    msg += `\n(Use \`node ${warning.name === "DeprecationWarning" ? "--trace-deprecation" : "--trace-warnings"} ...\` to show where the warning was created)`;
    __warnedHelper = true;
  }
  __log(msg);
}
let __exitCode;
function __validCode(code) {
  if (code === undefined || code === null) { return; }
  if (typeof code === "string" && code !== "" && Number.isInteger(+code)) { return; }
  if (typeof code !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "code" argument must be of type number. Received ' + __argType(code)); }
  if (!Number.isInteger(code)) { throw __nodeError(RangeError, "ERR_OUT_OF_RANGE", 'The value of "code" is out of range. It must be an integer. Received ' + code); }
}
function __hrNs() { return BigInt(Math.round(performance.timeOrigin + performance.now())) * 1000000n; }
function __sysError(syscall, code, errno, text, extra) {
  const e = new Error(text);
  Object.assign(e, { errno, code, syscall }, extra);
  return e;
}
// (0035) Its constructor node's C++ function (its own `arguments` and `caller`).
var process = Object.create(Object.create(__EventEmitter.prototype, { constructor: { value: __sloppy(__native(function process() {})), writable: true, enumerable: false, configurable: true } }));
Object.defineProperty(Object.getPrototypeOf(process).constructor, "prototype", { value: Object.getPrototypeOf(process) });
// (0034) The prelude's own reference (a script may assign `globalThis.process`).
const __process = process;
{
  const ro = (k, v) => Object.defineProperty(process, k, { value: v, writable: false, enumerable: true, configurable: true });
  ro("version", "v22.23.3");
  ro("versions", Object.freeze({ node: "22.23.3", acorn: "8.16.0", ada: "4.0.0", amaro: "1.1.8", ares: "1.34.8", brotli: "1.2.0", cjs_module_lexer: "2.2.0", cldr: "48.0", icu: "78.3", llhttp: "9.4.3", modules: "127", napi: "10", nbytes: "0.1.3", ncrypto: "0.0.1", nghttp2: "1.70.0", openssl: "3.6.4", simdjson: "4.6.8", simdutf: "6.5.0", sqlite: "3.53.3", tz: "2026a", undici: "6.28.1", unicode: "17.0", uv: "1.52.1", uvwasi: "0.0.23", v8: "12.4.254.21-node.57", zlib: "1.3.2", zstd: "1.5.7" }));
  ro("arch", "x64");
  ro("platform", "linux");
  ro("release", Object.freeze({ name: "node", lts: "Jod", sourceUrl: "https://nodejs.org/download/release/v22.23.3/node-v22.23.3.tar.gz", headersUrl: "https://nodejs.org/download/release/v22.23.3/node-v22.23.3-headers.tar.gz" }));
  // (0035) node's members in its order: its own JavaScript as `function`s
  // (with their prototypes), its C++'s as methods (none), the names it
  // gives them; nothing of a machine's behind them.
  const def = (k, v) => Object.defineProperty(process, k, { value: v, writable: true, enumerable: true, configurable: true });
  const named = (name, f) => Object.defineProperty(f, "name", { value: name });
  const eperm = (syscall) => { const e = new Error("EPERM, Operation not permitted"); Object.assign(e, { errno: 1, code: "EPERM", syscall }); return e; };
  def("_rawDebug", function _rawDebug(...args) { __write(__consoleFormat(...args) + "\n"); });
  ro("moduleLoadList", __lazyFixed("moduleLoadList", []));
  def("binding", function binding(module) { module = String(module); throw new Error(`No such module: ${module}`); });
  def("_linkedBinding", function _linkedBinding(module) { module = String(module); const e = new Error(`No such binding was linked: ${module}`); e.code = "ERR_INVALID_MODULE"; throw e; });
  process._events = { __proto__: null };
  process._eventsCount = 0;
  process._maxListeners = undefined;
  process.domain = null;
  let exiting = false;
  Object.defineProperty(process, "_exiting", { get() { return exiting; }, set(v) { exiting = !!v; }, enumerable: true, configurable: true });
  Object.defineProperty(process, "exitCode", { get() { return __exitCode; }, set(code) { __validCode(code); __exitCode = code; }, enumerable: true, configurable: false });
  ro("config", __lazyFixed("config", {}));
  def("dlopen", { dlopen(module, filename) {
    if (arguments.length < 2) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", "process.dlopen needs at least 2 arguments"); }
    if (module === undefined || module === null || module.exports === undefined || module.exports === null) { throw new TypeError("Cannot convert undefined or null to object"); }
    const e = new Error(`${filename}: cannot open shared object file: No such file or directory`); e.code = "ERR_DLOPEN_FAILED"; throw e;
  } }.dlopen);
  Object.defineProperty(process.dlopen, "length", { value: 0 });
  def("uptime", { uptime() { return performance.now() / 1000; } }.uptime);
  def("_getActiveRequests", { _getActiveRequests() { return []; } }._getActiveRequests);
  def("_getActiveHandles", { _getActiveHandles() { return []; } }._getActiveHandles);
  def("getActiveResourcesInfo", { getActiveResourcesInfo() { return []; } }.getActiveResourcesInfo);
  def("reallyExit", { reallyExit(code) { __exit(Number(code) | 0); } }.reallyExit);
  Object.defineProperty(process.reallyExit, "length", { value: 0 });
  def("_kill", { _kill(pid, sig) { return pid === 1 || pid === 0 || pid === -1 ? (sig === 0 ? 0 : -1) : -3; } }._kill);
  Object.defineProperty(process._kill, "length", { value: 0 });
  def("loadEnvFile", function loadEnvFile(path = undefined) {
    const p = path == null ? ".env" : `${path}`;
    throw __sysError("open", "ENOENT", -2, `ENOENT: no such file or directory, open '${p}'`, { path: p });
  });
  def("cpuUsage", function cpuUsage(prevValue) { return { user: 0, system: 0 }; });
  def("threadCpuUsage", function threadCpuUsage(prevValue) { return { user: 0, system: 0 }; });
  def("resourceUsage", function resourceUsage() { return { userCPUTime: 0, systemCPUTime: 0, maxRSS: 0, sharedMemorySize: 0, unsharedDataSize: 0, unsharedStackSize: 0, minorPageFault: 0, majorPageFault: 0, swappedOut: 0, fsRead: 0, fsWrite: 0, ipcSent: 0, ipcReceived: 0, signalsCount: 0, voluntaryContextSwitches: 0, involuntaryContextSwitches: 0 }; });
  def("memoryUsage", function memoryUsage() { return { rss: 0, heapTotal: 0, heapUsed: 0, external: 0, arrayBuffers: 0 }; });
  process.memoryUsage.rss = { rss() { return 0; } }.rss;
  def("constrainedMemory", { constrainedMemory() { return 0; } }.constrainedMemory);
  def("availableMemory", { availableMemory() { return 0; } }.availableMemory);
  def("kill", function kill(pid, sig) {
    if (typeof pid !== "number" || !Number.isInteger(pid)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "pid" argument must be of type number. Received ' + __argType(pid)); }
    if (pid === process.pid && sig === 0) { return true; }
    throw __sysError("kill", pid === process.pid ? "EPERM" : "ESRCH", pid === process.pid ? -1 : -3, pid === process.pid ? "kill EPERM" : "kill ESRCH");
  });
  def("exit", function exit(code) {
    if (code !== undefined) { process.exitCode = code; }
    if (!process._exiting) {
      process._exiting = true;
      process.emit("exit", process.exitCode || 0);
    }
    __exit(Number(process.exitCode || 0));
  });
  def("execve", function execve(execPath, args = [], env = process.env) {
    __internalUtil.emitExperimentalWarning("process.execve");
    const v = __nodeRequire("internal/validators");
    v.validateString(execPath, "execPath");
    v.validateArray(args, "args");
    for (let i = 0; i < args.length; i++) {
      const arg = args[i];
      if (typeof arg !== "string" || arg.includes("\u0000")) { throw __nodeError(TypeError, "ERR_INVALID_ARG_VALUE", `The property 'args[${i}]' must be a string without null bytes. Received ${__inspect(arg)}`); }
    }
    v.validateObject(env, "env");
    // There is no program to run in its place: node's failure (it aborts).
    __write("process.execve failed with error code ENOENT\n");
    __exit(134);
  });
  def("ref", function ref(maybeRefable) {
    if (maybeRefable == null) { return; }
    const fn = maybeRefable[Symbol.for("nodejs.ref")] || maybeRefable.ref;
    if (typeof fn === "function") { fn.call(maybeRefable); }
  });
  def("unref", function unref(maybeRefable) {
    if (maybeRefable == null) { return; }
    const fn = maybeRefable[Symbol.for("nodejs.unref")] || maybeRefable.unref;
    if (typeof fn === "function") { fn.call(maybeRefable); }
  });
  { let finalization; Object.defineProperty(process, "finalization", { get() { return (finalization ??= __finalization()); }, set(value) { finalization = value; }, enumerable: true, configurable: true }); }
  def("hrtime", function hrtime(time) {
    const ns = __hrNs();
    const s = Number(ns / 1000000000n), n = Number(ns % 1000000000n);
    if (time !== undefined) {
      if (!Array.isArray(time)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "time" argument must be an instance of Array. Received ' + __argType(time)); }
      if (time.length !== 2) { throw __nodeError(RangeError, "ERR_OUT_OF_RANGE", 'The value of "time" is out of range. It must be 2. Received ' + time.length); }
      const sec = s - time[0], nsec = n - time[1];
      return [nsec < 0 ? sec - 1 : sec, nsec < 0 ? nsec + 1e9 : nsec];
    }
    return [s, n];
  });
  process.hrtime.bigint = function hrtimeBigInt() { return __hrNs(); };
  def("openStdin", (0, function () { process.stdin.resume(); return process.stdin; }));
  for (const k of ["getuid", "geteuid", "getgid", "getegid"]) { def(k, { [k]() { return 1000; } }[k]); }
  def("getgroups", { getgroups() { return [1000]; } }.getgroups);
  Object.defineProperty(process, "allowedNodeEnvironmentFlags", { get() { const flags = __lazyFixed("allowedNodeEnvironmentFlags"); process.allowedNodeEnvironmentFlags = flags; return process.allowedNodeEnvironmentFlags; }, set(value) { Object.defineProperty(this, "allowedNodeEnvironmentFlags", { value, configurable: true, enumerable: true, writable: true }); }, enumerable: true, configurable: true });
  {
    // node's `deprecate(assert, …, "DEP0100")` (its `internal/util`'s, made later than this).
    const assert = function assert(x, msg) { if (!x) { const e = new Error(msg || "assertion error"); e.code = "ERR_ASSERTION"; throw e; } };
    let warned = false;
    const deprecated = function deprecated(...args) {
      if (!warned && !process.noDeprecation) { warned = true; process.emitWarning("process.assert() is deprecated. Please use the `assert` module instead.", "DeprecationWarning", "DEP0100", deprecated); }
      return Reflect.apply(assert, this, args);
    };
    Object.setPrototypeOf(deprecated, assert);
    deprecated.prototype = assert.prototype;
    Object.defineProperty(deprecated, "length", { value: 2 });
    def("assert", deprecated);
  }
  // node's, as it reports them (a script has no inspector, but node does).
  {
    const features = { inspector: true, debug: false, uv: true, ipv6: true, tls_alpn: true, tls_sni: true, tls_ocsp: true, tls: true, openssl_is_boringssl: false, get cached_builtins() { return true; }, get require_module() { return true; } };
    Object.defineProperty(features, "typescript", { get: { get() { return "strip"; } }.get, enumerable: true, configurable: true });
    Object.defineProperty(process, "features", { value: features, writable: false, enumerable: true, configurable: false });
  }
  def("_fatalException", named("", { _fatalException(er, fromPromise) { __fatal(er, fromPromise ? "unhandledRejection" : "uncaughtException", undefined); return true; } }._fatalException));
  let captureCallback = null;
  def("setUncaughtExceptionCaptureCallback", function setUncaughtExceptionCaptureCallback(fn) {
    if (fn === null) { captureCallback = null; return; }
    if (typeof fn !== "function") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "fn" argument must be of type function or null. Received ' + __argType(fn)); }
    if (captureCallback !== null) { throw __nodeError(Error, "ERR_UNCAUGHT_EXCEPTION_CAPTURE_ALREADY_SET", "`process.setupUncaughtExceptionCapture()` was called while a capture callback was already active"); }
    captureCallback = fn;
  });
  def("hasUncaughtExceptionCaptureCallback", function hasUncaughtExceptionCaptureCallback() { return captureCallback !== null; });
  __captureCallback = () => captureCallback;
  def("emitWarning", function emitWarning(warning, type, code, ctor) {
    let detail;
    if (type !== null && typeof type === "object" && !Array.isArray(type)) {
      ctor = type.ctor; code = type.code;
      if (typeof type.detail === "string") { detail = type.detail; }
      type = type.type || "Warning";
    } else if (typeof type === "function") {
      ctor = type; code = undefined; type = "Warning";
    }
    if (type !== undefined && typeof type !== "string") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "type" argument must be of type string. Received ' + __argType(type)); }
    if (typeof code === "function") { ctor = code; code = undefined; } else if (code !== undefined && typeof code !== "string") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "code" argument must be of type string. Received ' + __argType(code)); }
    if (typeof warning === "string") {
      const w = new Error(warning);
      w.name = String(type || "Warning");
      if (code !== undefined) { w.code = code; }
      if (detail !== undefined) { w.detail = detail; }
      warning = w;
    } else if (!(warning instanceof Error)) {
      throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "warning" argument must be of type string or an instance of Error. Received ' + __argType(warning));
    }
    process.nextTick((w) => process.emit("warning", w), warning);
  });
  def("nextTick", function nextTick(callback, ...args) {
    if (typeof callback !== "function") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "callback" argument must be of type function. Received ' + __argType(callback)); }
    if (process._exiting) { return; }
    __nextTick(callback, ...args);
  });
  def("_tickCallback", function runNextTicks() {});
  let sourceMaps = false;
  Object.defineProperty(process, "sourceMapsEnabled", { get: { get() { return sourceMaps; } }.get, enumerable: true, configurable: true });
  def("setSourceMapsEnabled", function setSourceMapsEnabled(val) { __nodeRequire("internal/validators").validateBoolean(val, "enabled"); sourceMaps = val; });
  def("getBuiltinModule", function getBuiltinModule(id) {
    __nodeRequire("internal/validators").validateString(id, "id");
    const name = id.startsWith("node:") ? id.slice(5) : id;
    if (__scriptModules.includes(name)) { return __nodeRequire(name); }
    if (__builtinNames.includes(name)) { __resolveModule(id); }
    return undefined;
  });
  def("_debugProcess", { _debugProcess(pid) { throw __sysError("kill", "ESRCH", -3, "kill ESRCH"); } }._debugProcess);
  Object.defineProperty(process._debugProcess, "length", { value: 0 });
  def("_debugEnd", { _debugEnd() {} }._debugEnd);
  def("_startProfilerIdleNotifier", named("", { f() {} }.f));
  def("_stopProfilerIdleNotifier", named("", { f() {} }.f));
  Object.defineProperty(process, "stdout", { get: function getStdout() { return (__stdout ??= __stdioWritable(1)); }, enumerable: true, configurable: true });
  Object.defineProperty(process, "stdin", { get: function getStdin() { return (__stdin ??= __stdioReadable()); }, enumerable: true, configurable: true });
  Object.defineProperty(process, "stderr", { get: function getStderr() { return (__stderr ??= __stdioWritable(2)); }, enumerable: true, configurable: true });
  def("abort", { abort() { __exit(134); } }.abort);
  def("umask", function wrappedUmask(mask) { return 0o22; });
  def("chdir", named("", function (directory) {
    if (typeof directory !== "string") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "directory" argument must be of type string. Received ' + __argType(directory)); }
    if (directory !== "/" && directory !== "." && directory !== "") { throw __sysError("chdir", "ENOENT", -2, `ENOENT: no such file or directory, chdir '/' -> '${directory}'`, { path: "/", dest: directory }); }
  }));
  def("cwd", function wrappedCwd() { return "/"; });
  def("initgroups", function initgroups(user, extraGroup) { throw eperm("initgroups"); });
  def("setgroups", function setgroups(groups) { throw eperm("setgroups"); });
  for (const k of ["setegid", "seteuid", "setgid", "setuid"]) { def(k, named("", function (id) { throw eperm(k); })); }
  // (0035) Of a prototype of its own, as node's.
  {
    const envProto = {};
    Object.defineProperty(envProto, "constructor", { value: __native((0, function () {})), writable: true, enumerable: false, configurable: true });
    process.env = Object.create(envProto);
  }
  process.title = "node";
  process.argv = ["node", "script"];
  process.execArgv = [];
  Object.defineProperty(process, "pid", { value: 1, writable: false, enumerable: true, configurable: true });
  process.ppid = 0;
  process.execPath = "node";
  process.debugPort = 9229;
  Object.defineProperty(process, "argv0", { value: "node", writable: false, enumerable: true, configurable: false });
  Object.defineProperty(process, "_preload_modules", { value: [], writable: false, enumerable: true, configurable: true });
  Object.defineProperty(process, "report", { get: { get() { return __nodeRequire("internal/process/report").report; } }.get, enumerable: true, configurable: true });
  process[__kShapeMode] = false;
  process[__kCapture] = false;
  Object.defineProperty(process, Symbol.toStringTag, { value: "process", writable: true, enumerable: false, configurable: false });
  // node's own listeners: its signals' (none here) and its warnings' printer.
  process.on("newListener", (0, (event) => {}));
  process.on("newListener", function startListeningIfSignal(type) {});
  process.on("removeListener", (0, (event) => {}));
  process.on("removeListener", function stopListeningIfSignal(type) {});
  process.on("warning", __onWarning);
}
// node's `process._fatalException`: an error nothing caught in a callback
// of the loop, or a rejection nothing handled (the interpreter calls
// `__fatal`, and goes on): `unhandledRejection`'s listeners, else
// `uncaughtExceptionMonitor`'s and `uncaughtException`'s (a rejection's
// reason that is no error as node's `UnhandledPromiseRejection`); with none,
// `exit` is emitted with 1 and the error ends the run (thrown again here,
// `__fatal` unset, so a throw out of a listener ends it too).
var __UnhandledPromiseRejection = class UnhandledPromiseRejection extends Error {
  constructor(reason) {
    super("This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason \"" + __noSideEffectsText(reason) + "\".");
    this.code = "ERR_UNHANDLED_REJECTION";
  }
};
Object.defineProperty(__UnhandledPromiseRejection.prototype, "name", { value: "UnhandledPromiseRejection", writable: true, enumerable: false, configurable: true });
function __noSideEffectsText(v) {
  if (typeof v === "symbol") { return v.toString(); }
  if (v === null || (typeof v !== "object" && typeof v !== "function")) { return String(v); }
  if (v instanceof Error) { const n = v.name, m = v.message; return m ? (n ? n + ": " + m : m) : n; }
  if (typeof v === "function") { return Function.prototype.toString.call(v); }
  const c = v.constructor;
  if (v.toString === Object.prototype.toString && typeof c === "function" && c.name && c !== Object) { return "#<" + c.name + ">"; }
  return Object.prototype.toString.call(v);
}
var __fatal = function (err, origin, promise) {
  const hook = __fatal;
  __fatal = undefined;
  if (origin === "unhandledRejection" && promise !== undefined && __process.listenerCount("unhandledRejection") > 0) {
    __process.emit("unhandledRejection", err, promise);
    __fatal = hook;
    return;
  }
  const error = origin === "unhandledRejection" && !(typeof err === "object" && err !== null && Object.hasOwn(err, "stack")) ? new __UnhandledPromiseRejection(err) : err;
  // (0035) A capture callback takes it instead of the listeners.
  const capture = __captureCallback();
  if (capture !== null) {
    capture(error);
    __fatal = hook;
    return;
  }
  if (__process.listenerCount("uncaughtException") > 0) {
    __process.emit("uncaughtExceptionMonitor", error, origin);
    __process.emit("uncaughtException", error, origin);
    __fatal = hook;
    return;
  }
  __process.emit("uncaughtExceptionMonitor", error, origin);
  if (!__process._exiting) {
    __process._exiting = true;
    __process.exitCode = 1;
    __process.emit("exit", 1);
  }
  throw err;
};
// The run's end, as node's process's: `beforeExit` while it schedules more,
// then `exit`; an exit code that isn't 0 fails the run.
async function __atExit() {
  while (__process.listenerCount("beforeExit") > 0) {
    __process.emit("beforeExit", Number(__process.exitCode || 0));
    const more = __pending();
    await __idle();
    if (!more) { break; }
  }
  if (!__process._exiting) {
    __process._exiting = true;
    __process.emit("exit", Number(__process.exitCode || 0));
  }
  if (Number(__process.exitCode || 0) !== 0) { __exit(Number(__process.exitCode)); }
}
// node's `timers/promises` `setTimeout` and `setImmediate`: what
// `setTimeout[util.promisify.custom]` gives (the interpreter's getter).
var __AbortError = class AbortError extends Error {
  constructor(message = "The operation was aborted", options = undefined) {
    super(message, options);
    this.code = "ABORT_ERR";
    this.name = "AbortError";
  }
};
function __timerPromise(kind, after, value, options) {
  try {
    if (kind === "setTimeout" && after !== undefined && typeof after !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "delay" argument must be of type number. Received ' + __argType(after)); }
    if (options === null || typeof options !== "object") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "options" argument must be of type object. Received ' + __argType(options)); }
    if (options.signal !== undefined && !(options.signal instanceof AbortSignal)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "options.signal" property must be an instance of AbortSignal. Received ' + __argType(options.signal)); }
    if (options.ref !== undefined && typeof options.ref !== "boolean") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "options.ref" property must be of type boolean. Received ' + __argType(options.ref)); }
  } catch (err) {
    return Promise.reject(err);
  }
  const { signal, ref = true } = options;
  if (signal !== undefined && signal.aborted) { return Promise.reject(new __AbortError(undefined, { cause: signal.reason })); }
  let oncancel;
  const ret = new Promise((resolve, reject) => {
    const t = kind === "setTimeout" ? setTimeout(resolve, after, value) : setImmediate(resolve, value);
    if (!ref) { t.unref(); }
    if (signal !== undefined) {
      oncancel = () => { (kind === "setTimeout" ? clearTimeout : clearImmediate)(t); reject(new __AbortError(undefined, { cause: signal.reason })); };
      signal.addEventListener("abort", oncancel);
    }
  });
  return oncancel !== undefined ? ret.finally(() => signal.removeEventListener("abort", oncancel)) : ret;
}
var __promisified_setTimeout = __native(function setTimeout(after, value, options = {}) { return __timerPromise("setTimeout", after, value, options); });
var __promisified_setImmediate = __native(function setImmediate(value, options = {}) { return __timerPromise("setImmediate", undefined, value, options); });
