
// node's built-in modules for `import … from "node:util"` (and `"util"`,
// and `await import("node:util")`): the interpreter compiles an import as
// `__import(specifier, names)` (a namespace, checked to have `names`) and
// `import(s)` as `__import(s)` (a promise of it). The modules node's own
// JavaScript makes (path, querystring, url, assert, util's parts, events'
// helpers, timers/promises) are node 22's code (`scripting_node/*.js`), run
// on `__primordials` and the internal modules below; each is made when
// first imported. What needs a machine (fs, child_process, net, http, …)
// isn't there: importing it fails, saying so.
function __uncurry(f) { return function (self, ...args) { return Reflect.apply(f, self, args); }; }
const __primordialRoots = ["Uint8ClampedArray", "AggregateError", "BigUint64Array", "ReferenceError", "BigInt64Array", "Float32Array", "Float64Array", "ArrayBuffer", "SyntaxError", "Uint16Array", "Uint32Array", "Int16Array", "Int32Array", "RangeError", "TypedArray", "Uint8Array", "EvalError", "Int8Array", "TypeError", "DataView", "Function", "URIError", "Iterator", "Boolean", "Promise", "Reflect", "WeakMap", "WeakRef", "WeakSet", "BigInt", "Number", "Object", "RegExp", "String", "Symbol", "Array", "Error", "Proxy", "Date", "JSON", "Math", "Map", "Set"];
const __primordialSpecial = {
  SafeMap: Map, SafeSet: Set, SafeWeakMap: WeakMap, SafeWeakSet: WeakSet, SafeWeakRef: WeakRef, SafeFinalizationRegistry: FinalizationRegistry,
  SafeArrayIterator: function SafeArrayIterator(a) { return a[Symbol.iterator](); },
  SafeStringIterator: function SafeStringIterator(s) { return s[Symbol.iterator](); },
  SafePromiseAll: (ps, f) => Promise.all(f ? ps.map(f) : ps),
  SafePromiseAllReturnVoid: (ps, f) => Promise.all(f ? ps.map(f) : ps).then(() => {}),
  SafePromiseAllReturnArrayLike: (ps, f) => Promise.all(f ? ps.map(f) : ps),
  SafePromiseAllSettled: (ps, f) => Promise.allSettled(f ? ps.map(f) : ps),
  SafePromiseRace: (ps, f) => Promise.race(f ? ps.map(f) : ps),
  SafePromisePrototypeFinally: (p, f) => p.finally(f),
  PromisePrototypeThen: (p, a, b) => p.then(a, b),
  PromiseResolve: (v) => Promise.resolve(v),
  PromiseReject: (v) => Promise.reject(v),
  TypedArrayPrototypeGetLength: (a) => a.length,
  TypedArrayPrototypeGetByteLength: (a) => a.byteLength,
  TypedArrayPrototypeGetByteOffset: (a) => a.byteOffset,
  TypedArrayPrototypeGetBuffer: (a) => a.buffer,
  TypedArrayPrototypeGetSymbolToStringTag: (a) => (ArrayBuffer.isView(a) && !(a instanceof DataView) ? Object.prototype.toString.call(a).slice(8, -1) : undefined),
  TypedArrayPrototypeSlice: (a, s, e) => a.slice(s, e),
  TypedArrayPrototypeSubarray: (a, s, e) => a.subarray(s, e),
  TypedArrayPrototypeFill: (a, ...r) => a.fill(...r),
  TypedArrayPrototypeSet: (a, ...r) => a.set(...r),
  ArrayBufferPrototypeGetByteLength: (a) => a.byteLength,
  ArrayBufferPrototypeSlice: (a, s, e) => a.slice(s, e),
  DataViewPrototypeGetByteLength: (a) => a.byteLength,
  DataViewPrototypeGetBuffer: (a) => a.buffer,
  DataViewPrototypeGetByteOffset: (a) => a.byteOffset,
  ErrorCaptureStackTrace: (e, f) => Error.captureStackTrace(e, f),
  globalThis,
  uncurryThis: __uncurry,
  applyBind: (f) => (self, args) => Reflect.apply(f, self, args),
  hardenRegExp: (r) => r,
  makeSafe: (u, s) => s,
  IteratorPrototype: Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]())),
  AsyncIteratorPrototype: Object.getPrototypeOf(Object.getPrototypeOf(async function* () {}).prototype),
  ArrayPrototypeSymbolIterator: __uncurry(Array.prototype[Symbol.iterator]),
  StringPrototypeSymbolIterator: __uncurry(String.prototype[Symbol.iterator]),
  decodeURIComponent, encodeURIComponent, decodeURI, encodeURI, parseInt, parseFloat, isNaN, isFinite,
};
function __primordial(name) {
  if (Object.hasOwn(__primordialSpecial, name)) { return __primordialSpecial[name]; }
  const root = __primordialRoots.find((r) => name.startsWith(r));
  if (root === undefined) { return undefined; }
  const C = globalThis[root];
  let rest = name.slice(root.length);
  if (rest === "") { return C; }
  const lower = (s) => s[0].toLowerCase() + s.slice(1);
  let target = C;
  let proto = false;
  if (rest.startsWith("Prototype")) { target = C.prototype; rest = rest.slice(9); proto = true; }
  let key;
  if (rest.startsWith("Symbol") && rest.length > 6) { key = Symbol[lower(rest.slice(6))]; }
  else if (proto && (rest.startsWith("Get") || rest.startsWith("Set")) && Object.getOwnPropertyDescriptor(target, lower(rest.slice(3)))?.get) {
    const d = Object.getOwnPropertyDescriptor(target, lower(rest.slice(3)));
    return __uncurry(rest.startsWith("Get") ? d.get : d.set);
  } else if (rest in target) { key = rest; } else { key = lower(rest); }
  const v = target[key];
  if (proto && typeof v === "function") { return __uncurry(v); }
  if (!proto && typeof v === "function" && C !== Math && C !== JSON && C !== Reflect) { return v.bind(C); }
  return v;
}
const __primordials = new Proxy({}, { get(t, k) { if (typeof k !== "string") { return undefined; } if (!Object.hasOwn(t, k)) { t[k] = __primordial(k); } return t[k]; } });
// node's `internal/errors`: its codes with its words.
function __formatList(array, type = "and") {
  switch (array.length) {
    case 0: return "";
    case 1: return `${array[0]}`;
    case 2: return `${array[0]} ${type} ${array[1]}`;
    case 3: return `${array[0]}, ${array[1]}, ${type} ${array[2]}`;
    default: return `${array.slice(0, -1).join(", ")}, ${type} ${array[array.length - 1]}`;
  }
}
function __specificType(value) {
  if (value === null) { return "null"; }
  if (value === undefined) { return "undefined"; }
  switch (typeof value) {
    case "bigint": return `type bigint (${value}n)`;
    case "number":
      if (value === 0) { return 1 / value === -Infinity ? "type number (-0)" : "type number (0)"; }
      return `type number (${value})`;
    case "boolean": return value ? "type boolean (true)" : "type boolean (false)";
    case "symbol": return `type symbol (${String(value)})`;
    case "function": return `function ${value.name}`;
    case "object":
      if (value.constructor && "name" in value.constructor) { return `an instance of ${value.constructor.name}`; }
      return `${__inspect(value, -1)}`;
    case "string":
      if (value.length > 28) { value = `${value.slice(0, 25)}...`; }
      if (value.indexOf("'") === -1) { return `type string ('${value}')`; }
      return `type string (${JSON.stringify(value)})`;
  }
}
const __kTypes = ["string", "function", "number", "object", "Function", "Object", "boolean", "bigint", "symbol"];
const __errorMessages = {
  ERR_INVALID_ARG_TYPE(name, expected, actual) {
    if (!Array.isArray(expected)) { expected = [expected]; }
    let msg = "The ";
    if (name.endsWith(" argument")) { msg += `${name} `; } else { msg += `"${name}" ${name.includes(".") ? "property" : "argument"} `; }
    msg += "must be ";
    const types = [], instances = [], other = [];
    for (const value of expected) {
      if (__kTypes.includes(value)) { types.push(value.toLowerCase()); }
      else if (/^[A-Z][a-zA-Z0-9]*$/.test(value)) { instances.push(value); }
      else { other.push(value); }
    }
    if (instances.length > 0) { const pos = types.indexOf("object"); if (pos !== -1) { types.splice(pos, 1); instances.push("Object"); } }
    if (types.length > 0) { msg += `${types.length > 1 ? "one of type" : "of type"} ${__formatList(types, "or")}`; if (instances.length > 0 || other.length > 0) { msg += " or "; } }
    if (instances.length > 0) { msg += `an instance of ${__formatList(instances, "or")}`; if (other.length > 0) { msg += " or "; } }
    if (other.length > 0) {
      if (other.length > 1) { msg += `one of ${__formatList(other, "or")}`; } else { if (other[0].toLowerCase() !== other[0]) { msg += "an "; } msg += `${other[0]}`; }
    }
    return msg + `. Received ${__specificType(actual)}`;
  },
  ERR_INVALID_ARG_VALUE(name, value, reason = "is invalid") {
    let inspected = __inspect(value);
    if (inspected.length > 128) { inspected = `${inspected.slice(0, 128)}...`; }
    return `The ${name.includes(".") ? "property" : "argument"} '${name}' ${reason}. Received ${inspected}`;
  },
  ERR_OUT_OF_RANGE(str, range, input, replaceDefaultBoolean = false) {
    let msg = replaceDefaultBoolean ? str : `The value of "${str}" is out of range.`;
    let received;
    if (Number.isInteger(input) && Math.abs(input) > 2 ** 32) { received = __separated(String(input)); }
    else if (typeof input === "bigint") { received = String(input); if (input > 2n ** 32n || input < -(2n ** 32n)) { received = __separated(received); } received += "n"; }
    else { received = __inspect(input); }
    return msg + ` It must be ${range}. Received ${received}`;
  },
  ERR_MISSING_ARGS(...args) {
    const len = args.length;
    const wrap = (a) => `"${a}"`;
    args = args.map((a) => (Array.isArray(a) ? a.map(wrap).join(" or ") : wrap(a)));
    return `The ${__formatList(args)} argument${len > 1 ? "s" : ""} must be specified`;
  },
  ERR_INVALID_THIS: 'Value of "this" must be of type %s',
  ERR_PARSE_ARGS_INVALID_OPTION_VALUE: "%s",
  ERR_PARSE_ARGS_UNEXPECTED_POSITIONAL: "Unexpected argument '%s'. This command does not take positional arguments",
  ERR_PARSE_ARGS_UNKNOWN_OPTION(option, allowPositionals) {
    const suggestDashDash = allowPositionals ? ". To specify a positional argument starting with a '-', place it at the end of the command after '--', as in '-- " + JSON.stringify(option) : "";
    return `Unknown option '${option}'${suggestDashDash}`;
  },
  ERR_INVALID_URL(input, base = null) { this.input = input; if (base != null) { this.base = base; } return "Invalid URL"; },
  ERR_AMBIGUOUS_ARGUMENT: 'The "%s" argument is ambiguous. %s',
  ERR_INVALID_URI: "URI malformed",
  ERR_INVALID_RETURN_VALUE(input, name, value) { return `Expected ${input} to be returned from the "${name}" function but got ${__specificType(value)}.`; },
  ERR_INVALID_STATE: "Invalid state: %s",
  ERR_UNHANDLED_ERROR(err = undefined) { const msg = "Unhandled error."; if (err === undefined) { return msg; } return `${msg} (${err})`; },
  ERR_INVALID_FILE_URL_PATH(reason, input) { this.input = input; return `File URL path ${reason}`; },
  ERR_INVALID_FILE_URL_HOST: 'File URL host must be "localhost" or empty on %s',
  ERR_INVALID_URL_SCHEME(expected) {
    if (typeof expected === "string") { expected = [expected]; }
    return `The URL must be ${expected.length === 2 ? `one of scheme ${expected[0]} or ${expected[1]}` : `of scheme ${expected[0]}`}`;
  },
  ERR_FALSY_VALUE_REJECTION(reason) { this.reason = reason; return "Promise was rejected with falsy value"; },
  ERR_UNKNOWN_ENCODING: "Unknown encoding: %s",
  ERR_METHOD_NOT_IMPLEMENTED: "The %s method is not implemented",
  ERR_UNKNOWN_SIGNAL: "Unknown signal: %s",
  ERR_ILLEGAL_CONSTRUCTOR: "Illegal constructor",
  ERR_CONSTRUCT_CALL_REQUIRED: "Class constructor %s cannot be invoked without 'new'",
  ERR_SOCKET_BAD_PORT(name, port, allowZero = true) { return `${name} should be ${allowZero ? ">=" : ">"} 0 and < 65536. Received ${__specificType(port)}.`; },
  ERR_INVALID_BUFFER_SIZE: "Buffer size must be a multiple of %s",
  ERR_UNKNOWN_BUILTIN_MODULE: "No such built-in module: %s",
  ERR_MODULE_NOT_FOUND: "%s",
  ERR_CRYPTO_HASH_FINALIZED: "Digest already called",
  ERR_CRYPTO_HASH_UPDATE_FAILED: "Hash update failed",
  ERR_CRYPTO_INVALID_DIGEST: "Invalid digest: %s",
  ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: "%s",
};
const __errorBases = { ERR_INVALID_ARG_TYPE: TypeError, ERR_INVALID_ARG_VALUE: TypeError, ERR_OUT_OF_RANGE: RangeError, ERR_MISSING_ARGS: TypeError, ERR_INVALID_THIS: TypeError, ERR_PARSE_ARGS_INVALID_OPTION_VALUE: TypeError, ERR_PARSE_ARGS_UNEXPECTED_POSITIONAL: TypeError, ERR_PARSE_ARGS_UNKNOWN_OPTION: TypeError, ERR_INVALID_URL: TypeError, ERR_AMBIGUOUS_ARGUMENT: TypeError, ERR_INVALID_URI: URIError, ERR_INVALID_RETURN_VALUE: TypeError, ERR_INVALID_STATE: Error, ERR_UNHANDLED_ERROR: Error, ERR_INVALID_FILE_URL_PATH: TypeError, ERR_INVALID_FILE_URL_HOST: TypeError, ERR_INVALID_URL_SCHEME: TypeError, ERR_FALSY_VALUE_REJECTION: Error, ERR_UNKNOWN_ENCODING: TypeError, ERR_METHOD_NOT_IMPLEMENTED: Error, ERR_UNKNOWN_SIGNAL: TypeError, ERR_ILLEGAL_CONSTRUCTOR: TypeError, ERR_CONSTRUCT_CALL_REQUIRED: TypeError, ERR_SOCKET_BAD_PORT: RangeError, ERR_INVALID_BUFFER_SIZE: RangeError, ERR_UNKNOWN_BUILTIN_MODULE: Error, ERR_MODULE_NOT_FOUND: Error, ERR_CRYPTO_HASH_FINALIZED: Error, ERR_CRYPTO_HASH_UPDATE_FAILED: Error, ERR_CRYPTO_INVALID_DIGEST: TypeError, ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: TypeError };
function __formatMessage(msg, args) { let i = 0; return msg.replace(/%[sdj%]/g, (m) => (m === "%%" ? "%" : String(args[i++]))); }
// A node error of `code`: `new codes.ERR_X(...args)` (with `RangeError`
// & co. as `codes.ERR_X.RangeError` for codes of several kinds).
function __codeError(key, Base) {
  const f = function NodeError(...args) {
    const e = new Base("");
    const msg = __errorMessages[key];
    const message = typeof msg === "function" ? Reflect.apply(msg, e, args) : __formatMessage(msg, args);
    Object.defineProperty(e, "message", { value: message, enumerable: false, writable: true, configurable: true });
    Object.defineProperty(e, "code", { value: key, enumerable: true, writable: true, configurable: true });
    Object.defineProperty(e, "toString", { value() { return `${this.name} [${key}]: ${this.message}`; }, enumerable: false, writable: true, configurable: true });
    const s = e.stack;
    e.stack = `${Base.name} [${key}]: ${message}` + s.slice(s.indexOf("\n") === -1 ? s.length : s.indexOf("\n"));
    if (new.target === undefined || new.target === f) { return e; }
    Object.setPrototypeOf(e, new.target.prototype);
    return e;
  };
  return f;
}
// (Each made when first asked for.)
const __codes = new Proxy({}, {
  get(t, k) {
    if (typeof k !== "string" || !Object.hasOwn(__errorMessages, k)) { return undefined; }
    if (!Object.hasOwn(t, k)) {
      const f = __codeError(k, __errorBases[k] || Error);
      for (const B of [TypeError, RangeError, Error]) { f[B.name] = __codeError(k, B); }
      f.HideStackFramesError = f;
      t[k] = f;
    }
    return t[k];
  },
});
class __AbortErrorNode extends Error {
  constructor(message = "The operation was aborted", options = undefined) {
    super(message, options);
    this.code = "ABORT_ERR";
    this.name = "AbortError";
  }
}
function __hideStackFrames(f) { return f; }
const __internalErrors = {
  codes: __codes, AbortError: __AbortError, hideStackFrames: __hideStackFrames, determineSpecificType: __specificType, formatList: __formatList,
  isErrorStackTraceLimitWritable: () => false, kIsNodeError: Symbol("kIsNodeError"),
  aggregateTwoErrors(inner, outer) { if (inner && outer && inner !== outer) { return new AggregateError([outer, inner], outer.message); } return inner || outer; },
  genericNodeError(message, props) { const e = new Error(message); Object.assign(e, props); return e; },
  ErrnoException: Error, ExceptionWithHostPort: Error, UVException: Error,
};
const __kEmptyObject = Object.freeze({ __proto__: null });
const __internalUtil = {
  kEmptyObject: __kEmptyObject,
  getLazy(f) { let v, done = false; return () => { if (!done) { v = f(); done = true; } return v; }; },
  isWindows: false, isMacOS: false,
  customInspectSymbol: __custom,
  kEnumerableProperty: { __proto__: null, enumerable: true },
  kIsEncodingSymbol: Symbol("kIsEncodingSymbol"),
  SideEffectFreeRegExpPrototypeSymbolReplace: (re, s, r) => s.replace(re, r),
  SideEffectFreeRegExpPrototypeSymbolSplit: (re, s, l) => s.split(re, l),
  spliceOne(list, index) { for (; index + 1 < list.length; index++) { list[index] = list[index + 1]; } list.pop(); },
  promisify: (f) => __nodeRequire("util").promisify(f),
  deprecate: (f, m, c) => __nodeRequire("util").deprecate(f, m, c),
  lazyDOMException: (m, n) => new DOMException(m, n),
  defineLazyProperties() {},
  join: (a, s) => a.join(s),
  once(callback) { let called = false; return function (...args) { if (called) { return; } called = true; return Reflect.apply(callback, this, args); }; },
  kEmitter: Symbol("kEmitter"),
  emitExperimentalWarning() {},
  getConstructorOf(obj) { while (obj) { const d = Object.getOwnPropertyDescriptor(obj, "constructor"); if (d !== undefined && typeof d.value === "function" && d.value.name !== "") { return d.value; } obj = Object.getPrototypeOf(obj); } return null; },
  isError: (e) => e instanceof Error,
  normalizeEncoding: (e) => { const n = __normEncoding(e); return n === "utf16le" ? "utf16le" : n; },
};
const __types = {
  isAnyArrayBuffer: (v) => v instanceof ArrayBuffer,
  isArgumentsObject: (v) => Object.prototype.toString.call(v) === "[object Arguments]",
  isArrayBuffer: (v) => v instanceof ArrayBuffer,
  isArrayBufferView: (v) => ArrayBuffer.isView(v),
  isAsyncFunction: (v) => typeof v === "function" && /^\[object Async(Generator)?Function\]$/.test(Object.prototype.toString.call(v)),
  isBigInt64Array: (v) => v instanceof BigInt64Array,
  isBigIntObject: (v) => typeof v === "object" && v !== null && Object.prototype.toString.call(v) === "[object BigInt]",
  isBigUint64Array: (v) => v instanceof BigUint64Array,
  isBooleanObject: (v) => v instanceof Boolean,
  isBoxedPrimitive: (v) => v instanceof Number || v instanceof String || v instanceof Boolean || ((typeof v === "object" && v !== null) && ["[object Symbol]", "[object BigInt]"].includes(Object.prototype.toString.call(v))),
  isCryptoKey: (v) => false,
  isDataView: (v) => v instanceof DataView,
  isDate: (v) => v instanceof Date,
  isExternal: (v) => false,
  isFloat16Array: (v) => false,
  isFloat32Array: (v) => v instanceof Float32Array,
  isFloat64Array: (v) => v instanceof Float64Array,
  isGeneratorFunction: (v) => typeof v === "function" && /^\[object (Async)?GeneratorFunction\]$/.test(Object.prototype.toString.call(v)),
  isGeneratorObject: (v) => typeof v === "object" && v !== null && /^\[object (Async)?Generator\]$/.test(Object.prototype.toString.call(v)),
  isInt16Array: (v) => v instanceof Int16Array,
  isInt32Array: (v) => v instanceof Int32Array,
  isInt8Array: (v) => v instanceof Int8Array,
  isKeyObject: (v) => false,
  isMap: (v) => v instanceof Map,
  isMapIterator: (v) => typeof v === "object" && v !== null && Object.prototype.toString.call(v) === "[object Map Iterator]",
  isModuleNamespaceObject: (v) => typeof v === "object" && v !== null && Object.getPrototypeOf(v) === null && v[Symbol.toStringTag] === "Module" && !Object.isExtensible(v),
  isNativeError: (v) => v instanceof Error,
  isNumberObject: (v) => v instanceof Number,
  isPromise: (v) => v instanceof Promise,
  isProxy: (v) => false,
  isRegExp: (v) => v instanceof RegExp,
  isSet: (v) => v instanceof Set,
  isSetIterator: (v) => typeof v === "object" && v !== null && Object.prototype.toString.call(v) === "[object Set Iterator]",
  isSharedArrayBuffer: (v) => false,
  isStringObject: (v) => v instanceof String,
  isSymbolObject: (v) => typeof v === "object" && v !== null && Object.prototype.toString.call(v) === "[object Symbol]",
  isTypedArray: (v) => ArrayBuffer.isView(v) && !(v instanceof DataView),
  isUint16Array: (v) => v instanceof Uint16Array,
  isUint32Array: (v) => v instanceof Uint32Array,
  isUint8Array: (v) => v instanceof Uint8Array,
  isUint8ClampedArray: (v) => v instanceof Uint8ClampedArray,
  isWeakMap: (v) => v instanceof WeakMap,
  isWeakSet: (v) => v instanceof WeakSet,
};
// node's own modules run on these (`require("internal/…")`).
const __moduleDefs = { __proto__: null };
const __moduleCache = { __proto__: null };
function __defineModule(id, f) { __moduleDefs[id] = f; }
function __nodeRequire(id) {
  if (id.startsWith("node:")) { id = id.slice(5); }
  if (id in __moduleCache) { return __moduleCache[id].exports; }
  const f = __moduleDefs[id];
  if (f === undefined) { throw new Error(`Cannot find module '${id}'`); }
  const module = { exports: {} };
  __moduleCache[id] = module;
  f(module, module.exports, __nodeRequire, __primordials, process);
  return module.exports;
}
__defineModule("internal/errors", (module) => { module.exports = __internalErrors; });
__defineModule("internal/util", (module) => { module.exports = __internalUtil; });
__defineModule("internal/util/types", (module) => { module.exports = __types; });
__defineModule("internal/util/colors", (module) => { module.exports = { blue: "", green: "", white: "", yellow: "", red: "", gray: "", clear: "", reset: "", hasColors: false, shouldColorize: () => false, refresh() {} }; });
__defineModule("internal/constants", (module) => { module.exports = { CHAR_UPPERCASE_A: 65, CHAR_LOWERCASE_A: 97, CHAR_UPPERCASE_Z: 90, CHAR_LOWERCASE_Z: 122, CHAR_DOT: 46, CHAR_FORWARD_SLASH: 47, CHAR_BACKWARD_SLASH: 92, CHAR_COLON: 58, CHAR_QUESTION_MARK: 63, CHAR_UNDERSCORE: 95, CHAR_LINE_FEED: 10, CHAR_CARRIAGE_RETURN: 13, CHAR_TAB: 9, CHAR_FORM_FEED: 12, CHAR_EXCLAMATION_MARK: 33, CHAR_HASH: 35, CHAR_SPACE: 32, CHAR_NO_BREAK_SPACE: 160, CHAR_ZERO_WIDTH_NOBREAK_SPACE: 65279, CHAR_LEFT_SQUARE_BRACKET: 91, CHAR_RIGHT_SQUARE_BRACKET: 93, CHAR_LEFT_ANGLE_BRACKET: 60, CHAR_RIGHT_ANGLE_BRACKET: 62, CHAR_LEFT_CURLY_BRACKET: 123, CHAR_RIGHT_CURLY_BRACKET: 125, CHAR_HYPHEN_MINUS: 45, CHAR_PLUS: 43, CHAR_DOUBLE_QUOTE: 34, CHAR_SINGLE_QUOTE: 39, CHAR_PERCENT: 37, CHAR_SEMICOLON: 59, CHAR_CIRCUMFLEX_ACCENT: 94, CHAR_GRAVE_ACCENT: 96, CHAR_AT: 64, CHAR_AMPERSAND: 38, CHAR_EQUAL: 61, CHAR_0: 48, CHAR_9: 57 }; });
__defineModule("internal/options", (module) => { module.exports = { getOptionValue: () => false }; });
// node's names of its modules (`import … from "node:x"`, `"x"`).
const __builtinNames = ["_http_agent", "_http_client", "_http_common", "_http_incoming", "_http_outgoing", "_http_server", "_stream_duplex", "_stream_passthrough", "_stream_readable", "_stream_transform", "_stream_wrap", "_stream_writable", "_tls_common", "_tls_wrap", "assert", "assert/strict", "async_hooks", "buffer", "child_process", "cluster", "console", "constants", "crypto", "dgram", "diagnostics_channel", "dns", "dns/promises", "domain", "events", "fs", "fs/promises", "http", "http2", "https", "inspector", "inspector/promises", "module", "net", "os", "path", "path/posix", "path/win32", "perf_hooks", "process", "punycode", "querystring", "readline", "readline/promises", "repl", "stream", "stream/consumers", "stream/promises", "stream/web", "string_decoder", "sys", "timers", "timers/promises", "tls", "trace_events", "tty", "url", "util", "util/types", "v8", "vm", "wasi", "worker_threads", "zlib"];
const __scriptModules = ["assert", "assert/strict", "buffer", "console", "crypto", "events", "os", "path", "path/posix", "perf_hooks", "process", "querystring", "string_decoder", "timers", "timers/promises", "url", "util", "util/types"];
const __namespaces = { __proto__: null };
function __namespace(id) {
  if (id in __namespaces) { return __namespaces[id]; }
  const exports = __nodeRequire(id);
  const ns = Object.create(null);
  const keys = Object.keys(exports).filter((k) => k !== "default");
  keys.push("default");
  keys.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  for (const k of keys) { Object.defineProperty(ns, k, { value: k === "default" ? exports : exports[k], writable: true, enumerable: true, configurable: false }); }
  Object.defineProperty(ns, Symbol.toStringTag, { value: "Module", writable: false, enumerable: false, configurable: false });
  Object.preventExtensions(ns);
  __namespaces[id] = ns;
  return ns;
}
function __resolveModule(specifier) {
  if (typeof specifier !== "string") { specifier = String(specifier); }
  const id = specifier.startsWith("node:") ? specifier.slice(5) : specifier;
  if (__scriptModules.includes(id)) { return id; }
  if (__builtinNames.includes(id)) {
    throw __codeError("ERR_UNKNOWN_BUILTIN_MODULE", Error)(`node:${id} (scripts have no file system, network, processes or threads: their modules are ${__scriptModules.map((m) => "node:" + m).join(", ")})`);
  }
  if (specifier.startsWith("node:")) { throw __codeError("ERR_UNKNOWN_BUILTIN_MODULE", Error)(specifier); }
  if (/^(\.{0,2}\/|file:|data:|https?:)/.test(specifier)) {
    throw __codeError("ERR_MODULE_NOT_FOUND", Error)(`Cannot find module '${specifier.startsWith("/") ? specifier : "/" + specifier.replace(/^\.\.?\//, "")}' imported from /script (a script has no files to import)`);
  }
  throw __codeError("ERR_MODULE_NOT_FOUND", Error)(`Cannot find package '${specifier}' imported from /script (a script has no packages: only node's modules ${__scriptModules.map((m) => "node:" + m).join(", ")})`);
}
function __import(specifier, names) {
  if (names === undefined) {
    try { return Promise.resolve(__namespace(__resolveModule(specifier))); } catch (e) { return Promise.reject(e); }
  }
  const ns = __namespace(__resolveModule(specifier));
  for (const n of names) {
    if (!(n in ns)) { throw new SyntaxError(`The requested module '${specifier}' does not provide an export named '${n}'`); }
  }
  return ns;
}
// The modules made here (not node's own code): util's `inspect` on the
// interpreter's, buffer, os (fixed, machine-free figures as `process`'s),
// timers, string_decoder, crypto (hashes by the interpreter's `__digest`,
// randomness the logged one), process, perf_hooks, console.
function __utilInspect(value, opts) {
  let o = { ...__utilInspect.defaultOptions };
  if (typeof opts === "boolean" || arguments.length > 2) {
    if (opts !== undefined) { o.showHidden = opts; }
    if (arguments.length >= 3 && arguments[2] !== undefined) { o.depth = arguments[2]; }
    if (arguments.length >= 4 && arguments[3] !== undefined) { o.colors = arguments[3]; }
  } else if (opts !== null && typeof opts === "object") {
    o = { ...o, ...opts };
  }
  return __inspect(value, o.depth === undefined ? 2 : o.depth === null ? Infinity : o.depth, o);
}
Object.defineProperty(__utilInspect, "name", { value: "inspect" });
__utilInspect.custom = __custom;
__utilInspect.defaultOptions = { showHidden: false, depth: 2, colors: false, customInspect: true, showProxy: false, maxArrayLength: 100, maxStringLength: 10000, breakLength: 80, compact: 3, sorted: false, getters: false, numericSeparator: false };
__utilInspect.colors = Object.assign({ __proto__: null }, { reset: [0, 0], bold: [1, 22], dim: [2, 22], italic: [3, 23], underline: [4, 24], blink: [5, 25], inverse: [7, 27], hidden: [8, 28], strikethrough: [9, 29], doubleunderline: [21, 24], black: [30, 39], red: [31, 39], green: [32, 39], yellow: [33, 39], blue: [34, 39], magenta: [35, 39], cyan: [36, 39], white: [37, 39], bgBlack: [40, 49], bgRed: [41, 49], bgGreen: [42, 49], bgYellow: [43, 49], bgBlue: [44, 49], bgMagenta: [45, 49], bgCyan: [46, 49], bgWhite: [47, 49], framed: [51, 54], overlined: [53, 55], gray: [90, 39], redBright: [91, 39], greenBright: [92, 39], yellowBright: [93, 39], blueBright: [94, 39], magentaBright: [95, 39], cyanBright: [96, 39], whiteBright: [97, 39], bgGray: [100, 49], bgRedBright: [101, 49], bgGreenBright: [102, 49], bgYellowBright: [103, 49], bgBlueBright: [104, 49], bgMagentaBright: [105, 49], bgCyanBright: [106, 49], bgWhiteBright: [107, 49] });
__utilInspect.styles = Object.assign({ __proto__: null }, { special: "cyan", number: "yellow", bigint: "yellow", boolean: "yellow", undefined: "grey", null: "bold", string: "green", symbol: "green", date: "magenta", regexp: "red", module: "underline" });
const __ansi = new RegExp("[\\u001B\\u009B][[\\]()#;?]*(?:(?:(?:(?:;[-a-zA-Z\\d\\/\\#&.:=?%@~_]+)*|[a-zA-Z\\d]+(?:;[-a-zA-Z\\d\\/\\#&.:=?%@~_]*)*)?(?:\\u0007|\\u001B\\u005C|\\u009C))|(?:(?:\\d{1,4}(?:;\\d{0,4})*)?[\\dA-PR-TZcf-ntqry=><~]))", "g");
__defineModule("internal/util/inspect", (module) => {
  module.exports = {
    inspect: __utilInspect, format: (...a) => __format(...a), formatWithOptions(inspectOptions, ...args) { __nodeRequire("internal/validators").validateObject(inspectOptions, "inspectOptions", __nodeRequire("internal/validators").kValidateObjectAllowArray); return __format(...args); },
    stripVTControlCharacters(str) { __nodeRequire("internal/validators").validateString(str, "str"); return str.replace(__ansi, ""); },
    isError: (e) => e instanceof Error, identicalSequenceRange: () => ({ len: 0, offset: 0 }),
  };
});
const __codesWarned = new Set();
function __deprecationEmitter(code, msg, deprecated) {
  let warned = false;
  return function () {
    if (warned) { return; }
    warned = true;
    if (code === "ExperimentalWarning") { process.emitWarning(msg, code, deprecated); }
    else if (code !== undefined) { if (!__codesWarned.has(code)) { process.emitWarning(msg, "DeprecationWarning", code, deprecated); __codesWarned.add(code); } }
    else { process.emitWarning(msg, "DeprecationWarning", deprecated); }
  };
}
Object.assign(__internalUtil, {
  deprecate(fn, msg, code, useEmitSync, modifyPrototype = true) {
    if (code !== undefined) { __nodeRequire("internal/validators").validateString(code, "code"); }
    const emit = __deprecationEmitter(code, msg, deprecated);
    function deprecated(...args) {
      if (!process.noDeprecation) { emit(); }
      if (new.target) { return Reflect.construct(fn, args, new.target); }
      return Reflect.apply(fn, this, args);
    }
    if (modifyPrototype) {
      // (A function's prototype can't be a function here.)
      try { Object.setPrototypeOf(deprecated, fn); } catch {}
      if (fn.prototype) { deprecated.prototype = fn.prototype; }
      Object.defineProperty(deprecated, "length", { ...Object.getOwnPropertyDescriptor(fn, "length") });
    }
    return deprecated;
  },
  promisify(original) {
    __nodeRequire("internal/validators").validateFunction(original, "original");
    const kCustom = Symbol.for("nodejs.util.promisify.custom");
    if (original[kCustom]) {
      const fn = original[kCustom];
      __nodeRequire("internal/validators").validateFunction(fn, "util.promisify.custom");
      return Object.defineProperty(fn, kCustom, { value: fn, enumerable: false, writable: false, configurable: true });
    }
    function fn(...args) {
      return new Promise((resolve, reject) => {
        args.push((err, ...values) => { if (err) { return reject(err); } resolve(values[0]); });
        if (Reflect.apply(original, this, args) instanceof Promise) { process.emitWarning("Calling promisify on a function that returns a Promise is likely a mistake.", "DeprecationWarning", "DEP0174"); }
      });
    }
    try { Object.setPrototypeOf(fn, Object.getPrototypeOf(original)); } catch {}
    Object.defineProperty(fn, kCustom, { value: fn, enumerable: false, writable: false, configurable: true });
    return Object.defineProperties(fn, Object.getOwnPropertyDescriptors(original));
  },
  getSystemErrorMap() { return new Map(__uvErrors.map(([n, name, m]) => [n, [name, m]])); },
  getSystemErrorName(err) { const e = __uvErrors.find((x) => x[0] === err); return e ? e[1] : `Unknown system error ${err}`; },
  getSystemErrorMessage(err) { const e = __uvErrors.find((x) => x[0] === err); return e ? e[2] : `Unknown system error ${err}`; },
  defineLazyProperties(target, id, keys, enumerable = true) {
    for (const key of keys) {
      let value, has = false;
      Object.defineProperty(target, key, {
        enumerable, configurable: true,
        get: { [`get ${key}`]() { if (!has) { value = __nodeRequire(id)[key]; has = true; } return value; } }[`get ${key}`],
        set: { [`set ${key}`](v) { value = v; has = true; } }[`set ${key}`],
      });
    }
  },
  setOwnProperty(obj, key, value) { return Object.defineProperty(obj, key, { configurable: true, enumerable: true, value, writable: true }); },
  SymbolDispose: Symbol.dispose, SymbolAsyncDispose: Symbol.asyncDispose,
});
const __uvErrors = [[-7, "E2BIG", "argument list too long"], [-13, "EACCES", "permission denied"], [-98, "EADDRINUSE", "address already in use"], [-99, "EADDRNOTAVAIL", "address not available"], [-11, "EAGAIN", "resource temporarily unavailable"], [-9, "EBADF", "bad file descriptor"], [-16, "EBUSY", "resource busy or locked"], [-125, "ECANCELED", "operation canceled"], [-103, "ECONNABORTED", "software caused connection abort"], [-111, "ECONNREFUSED", "connection refused"], [-104, "ECONNRESET", "connection reset by peer"], [-17, "EEXIST", "file already exists"], [-14, "EFAULT", "bad address in system call argument"], [-27, "EFBIG", "file too large"], [-113, "EHOSTUNREACH", "host is unreachable"], [-4, "EINTR", "interrupted system call"], [-22, "EINVAL", "invalid argument"], [-5, "EIO", "i/o error"], [-21, "EISDIR", "illegal operation on a directory"], [-40, "ELOOP", "too many symbolic links encountered"], [-24, "EMFILE", "too many open files"], [-36, "ENAMETOOLONG", "name too long"], [-100, "ENETDOWN", "network is down"], [-101, "ENETUNREACH", "network is unreachable"], [-23, "ENFILE", "file table overflow"], [-19, "ENODEV", "no such device"], [-2, "ENOENT", "no such file or directory"], [-12, "ENOMEM", "not enough memory"], [-28, "ENOSPC", "no space left on device"], [-38, "ENOSYS", "function not implemented"], [-107, "ENOTCONN", "socket is not connected"], [-20, "ENOTDIR", "not a directory"], [-39, "ENOTEMPTY", "directory not empty"], [-88, "ENOTSOCK", "socket operation on non-socket"], [-95, "ENOTSUP", "operation not supported on socket"], [-1, "EPERM", "operation not permitted"], [-32, "EPIPE", "broken pipe"], [-30, "EROFS", "read-only file system"], [-29, "ESPIPE", "invalid seek"], [-3, "ESRCH", "no such process"], [-110, "ETIMEDOUT", "connection timed out"], [-26, "ETXTBSY", "text file is busy"], [-18, "EXDEV", "cross-device link not permitted"], [-4094, "UNKNOWN", "unknown error"], [-4095, "EOF", "end of file"]];
__defineModule("internal/util/debuglog", (module) => {
  function debuglog(set, cb) {
    function debug(...args) {}
    let test = () => false;
    const logger = (...args) => debug(...args);
    logger.enabled = false;
    return logger;
  }
  module.exports = { debuglog, debugWithTimer: () => () => {} };
});
__defineModule("internal/streams/utils", (module) => {
  module.exports = {
    isReadableStream: (o) => false, isWritableStream: (o) => false,
    isNodeStream: (obj) => !!(obj && (obj._readableState || obj._writableState || (typeof obj.write === "function" && typeof obj.on === "function") || (typeof obj.pipe === "function" && typeof obj.on === "function"))),
  };
});
__defineModule("internal/abort_controller", (module) => {
  module.exports = {
    transferableAbortSignal: (s) => s, transferableAbortController: () => new AbortController(),
    async aborted(signal, resource) {
      if (signal === undefined) { throw new __codes.ERR_INVALID_ARG_TYPE("signal", "AbortSignal", signal); }
      __nodeRequire("internal/validators").validateAbortSignal(signal, "signal");
      __nodeRequire("internal/validators").validateObject(resource, "resource", __nodeRequire("internal/validators").kValidateObjectAllowObjects);
      if (signal.aborted) { return; }
      return new Promise((resolve) => signal.addEventListener("abort", () => resolve(), { once: true }));
    },
  };
});
__defineModule("internal/console/global", (module) => { module.exports = console; });
__defineModule("internal/fixed_queue", (module) => {
  module.exports = class FixedQueue {
    constructor() { this.items = []; }
    isEmpty() { return this.items.length === 0; }
    push(x) { this.items.push(x); }
    shift() { return this.items.shift(); }
  };
});
__defineModule("internal/event_target", (module) => { module.exports = { isEventTarget: __isEventTarget, kEvents: __kEvents, kResistStopPropagation: __kResistStopPropagation }; });
__defineModule("internal/events/symbols", (module) => { module.exports = { kFirstEventParam: Symbol("nodejs.kFirstEventParam") }; });
__defineModule("internal/encoding", (module) => { module.exports = { TextEncoder, TextDecoder }; });
__defineModule("internal/mime", (module) => { module.exports = {}; });
__defineModule("internal/util/diff", (module) => { module.exports = {}; });
__defineModule("internal/util/trace_sigint", (module) => { module.exports = { setTraceSigInt() {} }; });
__defineModule("internal/assert", (module) => { module.exports = function assert(value, message) { if (!value) { throw new Error(message || "Assertion failed"); } }; });
__defineModule("internal/assert/calltracker", (module) => {
  module.exports = class CallTracker { constructor() { throw new Error("assert.CallTracker is not available in scripts"); } };
});
__defineModule("internal/errors/error_source", (module) => {
  // The first expression at a stack's top frame, as node's (tokens enough
  // for a call's `assert.ok(x)`): the line from the script's own source.
  function tokens(code) {
    const out = [];
    let i = 0;
    while (i < code.length) {
      const c = code[i];
      if (/\s/.test(c)) { i++; continue; }
      const start = i;
      if (/[A-Za-z_$]/.test(c)) { while (i < code.length && /[\w$]/.test(code[i])) { i++; } out.push({ start, label: "name" }); continue; }
      if (/[0-9]/.test(c)) { while (i < code.length && /[\w.]/.test(code[i])) { i++; } out.push({ start, label: "num" }); continue; }
      if (c === "'" || c === '"' || c === "`") { i++; while (i < code.length && code[i] !== c) { if (code[i] === "\\") { i++; } i++; } i++; out.push({ start, label: c === "`" ? "template" : "string" }); continue; }
      if (code.startsWith("?.", i)) { i += 2; out.push({ start, label: "?." }); continue; }
      i++;
      out.push({ start, label: c });
    }
    return out;
  }
  function getFirstExpression(code, startColumn) {
    const memberAccessTokens = [".", "?.", "[", "]"];
    const memberNameTokens = ["name", "string", "num"];
    let lastToken, firstMemberAccessNameToken, terminatingCol, parenLvl = 0;
    for (const token of tokens(code)) {
      if (token.start < startColumn) {
        if (token.label === ";") { firstMemberAccessNameToken = null; continue; }
        if (memberAccessTokens.includes(token.label) && lastToken?.label === "name") { firstMemberAccessNameToken ??= lastToken; }
        else if (!memberAccessTokens.includes(token.label) && !memberNameTokens.includes(token.label)) { firstMemberAccessNameToken = null; }
        lastToken = token;
        continue;
      }
      if (token.label === "(") { parenLvl++; continue; }
      if (token.label === ")") { parenLvl--; if (parenLvl === 0) { terminatingCol = token.start + 1; break; } continue; }
      if (token.label === ";") { terminatingCol = token; break; }
    }
    const start = firstMemberAccessNameToken?.start ?? startColumn;
    return code.slice(start, terminatingCol);
  }
  function getErrorSourceExpression(error) {
    const m = /\n    at (?:.*\()?script:(\d+):(\d+)\)?/.exec(error.stack);
    if (!m) { return; }
    const line = __sourceLine(Number(m[1]));
    if (typeof line !== "string") { return; }
    return getFirstExpression(line, Number(m[2]) - 1);
  }
  module.exports = { getErrorSourceExpression };
});
__defineModule("internal/url", (module) => {
  const { codes: { ERR_INVALID_ARG_TYPE, ERR_INVALID_URL_SCHEME, ERR_INVALID_FILE_URL_HOST, ERR_INVALID_FILE_URL_PATH, ERR_MISSING_ARGS } } = __internalErrors;
  const isURL = (v) => v instanceof URL;
  function getPathFromURLPosix(url) {
    if (url.hostname !== "") { throw new ERR_INVALID_FILE_URL_HOST("linux"); }
    const pathname = url.pathname;
    for (let n = 0; n < pathname.length; n++) {
      if (pathname[n] === "%") {
        const third = pathname.codePointAt(n + 2) | 0x20;
        if (pathname[n + 1] === "2" && third === 102) { throw new ERR_INVALID_FILE_URL_PATH("must not include encoded / characters", url); }
      }
    }
    return pathname.includes("%") ? decodeURIComponent(pathname) : pathname;
  }
  function fileURLToPath(path, options = __kEmptyObject) {
    if (typeof path === "string") { path = new URL(path); } else if (!isURL(path)) { throw new ERR_INVALID_ARG_TYPE("path", ["string", "URL"], path); }
    if (path.protocol !== "file:") { throw new ERR_INVALID_URL_SCHEME("file"); }
    if (options?.windows) { throw new Error("fileURLToPath's windows paths are not available in scripts"); }
    return getPathFromURLPosix(path);
  }
  function pathToFileURL(filepath, options = __kEmptyObject) {
    let resolved = __nodeRequire("path").posix.resolve(filepath);
    if (filepath.charCodeAt(filepath.length - 1) === 47 && resolved[resolved.length - 1] !== "/") { resolved += "/"; }
    const escaped = resolved.replace(/%/g, "%25").replace(/\\/g, "%5C").replace(/\n/g, "%0A").replace(/\r/g, "%0D").replace(/\t/g, "%09").replace(/\?/g, "%3F").replace(/#/g, "%23");
    return new URL("file://" + escaped);
  }
  function urlToHttpOptions(url) {
    const { hostname, pathname, port, username, password, search } = url;
    const options = { __proto__: null, ...url, protocol: url.protocol, hostname: hostname && hostname[0] === "[" ? hostname.slice(1, -1) : hostname, hash: url.hash, search, pathname, path: `${pathname || ""}${search || ""}`, href: url.href };
    if (port !== "") { options.port = Number(port); }
    if (username || password) { options.auth = `${decodeURIComponent(username)}:${decodeURIComponent(password)}`; }
    return options;
  }
  function domainToASCII(domain) { if (arguments.length < 1) { throw new ERR_MISSING_ARGS("domain"); } try { return new URL(`ws://${domain}`).hostname; } catch { return ""; } }
  function domainToUnicode(domain) {
    if (arguments.length < 1) { throw new ERR_MISSING_ARGS("domain"); }
    let ascii;
    try { ascii = new URL(`ws://${domain}`).hostname; } catch { return ""; }
    return ascii.split(".").map((l) => (l.startsWith("xn--") ? __punyDecode(l.slice(4)) : l)).join(".");
  }
  module.exports = {
    URL, URLSearchParams, isURL, fileURLToPath, fileURLToPathBuffer: (p, o) => Buffer.from(fileURLToPath(p, o)), pathToFileURL, toPathIfFileURL: (p) => (isURL(p) ? fileURLToPath(p) : p),
    domainToASCII, domainToUnicode, urlToHttpOptions,
    unsafeProtocol: new Set(["javascript", "javascript:"]), hostlessProtocol: new Set(["javascript", "javascript:"]),
    slashedProtocol: new Set(["http", "http:", "https", "https:", "ftp", "ftp:", "gopher", "gopher:", "file", "file:", "ws", "ws:", "wss", "wss:"]),
  };
});
// RFC 3492's decoding (a label's after `xn--`).
function __punyDecode(input) {
  const base = 36, tMin = 1, tMax = 26, skew = 38, damp = 700;
  const output = [];
  let i = 0, n = 128, bias = 72;
  let basic = input.lastIndexOf("-");
  if (basic < 0) { basic = 0; }
  for (let j = 0; j < basic; ++j) { output.push(input.charCodeAt(j)); }
  const adapt = (delta, numPoints, firstTime) => {
    let k = 0;
    delta = firstTime ? Math.floor(delta / damp) : delta >> 1;
    delta += Math.floor(delta / numPoints);
    for (; delta > ((base - tMin) * tMax) >> 1; k += base) { delta = Math.floor(delta / (base - tMin)); }
    return Math.floor(k + ((base - tMin + 1) * delta) / (delta + skew));
  };
  for (let index = basic > 0 ? basic + 1 : 0; index < input.length;) {
    const oldi = i;
    for (let w = 1, k = base; ; k += base) {
      const c = input.charCodeAt(index++);
      const digit = c - 48 < 10 ? c - 22 : c - 65 < 26 ? c - 65 : c - 97 < 26 ? c - 97 : base;
      i += digit * w;
      const t = k <= bias ? tMin : k >= bias + tMax ? tMax : k - bias;
      if (digit < t) { break; }
      w *= base - t;
    }
    const out = output.length + 1;
    bias = adapt(i - oldi, out, oldi === 0);
    n += Math.floor(i / out);
    i %= out;
    output.splice(i++, 0, n);
  }
  return String.fromCodePoint(...output);
}
function __parseEnv(content) {
  const out = {};
  const lines = content.replace(/\r\n?/g, "\n");
  const re = /^\s*(?:export\s+)?([\w.-]+)(?:\s*=\s*?|:\s+?)(\s*'(?:\\'|[^'])*'|\s*"(?:\\"|[^"])*"|\s*`(?:\\`|[^`])*`|[^#\n]+)?\s*(?:#.*)?$/gm;
  let m;
  while ((m = re.exec(lines)) !== null) {
    let value = (m[2] || "").trim();
    const q = value[0];
    value = value.replace(/^(['"`])([\s\S]*)\1$/, "$2");
    if (q === '"') { value = value.replace(/\\n/g, "\n").replace(/\\r/g, "\r"); }
    out[m[1]] = value;
  }
  return out;
}
function __getCallSites(frameCount) {
  const stack = new Error().stack.split("\n").slice(3, 3 + frameCount);
  return stack.map((l) => {
    const m = /at (?:(.*) \()?(.*?):(\d+):(\d+)\)?$/.exec(l) || [];
    return { __proto__: null, functionName: m[1] || "", scriptId: "0", scriptName: m[2] || "", lineNumber: Number(m[3]) || 0, column: Number(m[4]) || 0, columnNumber: Number(m[4]) || 0 };
  });
}
__defineModule("buffer", (module) => {
  const constants = { MAX_LENGTH: __kMaxLength, MAX_STRING_LENGTH: __kStringMaxLength };
  Object.defineProperties(constants, { MAX_LENGTH: { enumerable: true, writable: false, configurable: false }, MAX_STRING_LENGTH: { enumerable: true, writable: false, configurable: false } });
  module.exports = {
    Buffer, SlowBuffer: __internalUtil.deprecate(SlowBuffer, "SlowBuffer() is deprecated. Please use Buffer.allocUnsafeSlow()", "DEP0030"),
    transcode(source, fromEnc, toEnc) { return Buffer.from(Buffer.from(source).toString(fromEnc), toEnc); },
    isUtf8(input) { try { new TextDecoder("utf-8", { fatal: true }).decode(input); return true; } catch { return false; } },
    isAscii(input) { const b = input instanceof ArrayBuffer ? new Uint8Array(input) : new Uint8Array(input.buffer, input.byteOffset, input.byteLength); for (let i = 0; i < b.length; i++) { if (b[i] > 127) { return false; } } return true; },
    kMaxLength: __kMaxLength, kStringMaxLength: __kStringMaxLength, btoa, atob, constants,
    get INSPECT_MAX_BYTES() { return __INSPECT_MAX_BYTES; }, set INSPECT_MAX_BYTES(v) { __nodeRequire("internal/validators").validateNumber(v, "INSPECT_MAX_BYTES", 0); __INSPECT_MAX_BYTES = v; },
  };
});
__defineModule("string_decoder", (module) => {
  // node's `StringDecoder`: the bytes of a character split between writes kept.
  const { codes: { ERR_INVALID_ARG_TYPE, ERR_UNKNOWN_ENCODING } } = __internalErrors;
  const kNativeDecoder = Symbol("kNativeDecoder");
  function StringDecoder(encoding) {
    const enc = __normEncoding(encoding);
    if (enc === undefined) { throw new ERR_UNKNOWN_ENCODING(encoding); }
    this.encoding = enc;
    this[kNativeDecoder] = { pending: [] };
  }
  const need = (enc, bytes) => {
    if (enc === "utf8") {
      let i = bytes.length - 1, n = 0;
      while (i >= 0 && n < 4 && (bytes[i] & 0xc0) === 0x80) { i--; n++; }
      if (i < 0) { return 0; }
      const b = bytes[i];
      const len = b >= 0xf0 && b < 0xf8 ? 4 : b >= 0xe0 ? 3 : b >= 0xc0 ? 2 : 1;
      return len > n + 1 ? n + 1 : 0;
    }
    if (enc === "utf16le") {
      if (bytes.length % 2 === 1) { return 1; }
      const last = bytes.length >= 2 ? bytes[bytes.length - 2] | (bytes[bytes.length - 1] << 8) : 0;
      return last >= 0xd800 && last <= 0xdbff ? 2 : 0;
    }
    if (enc === "base64" || enc === "base64url") { return bytes.length % 3; }
    return 0;
  };
  StringDecoder.prototype.write = function write(buf) {
    if (typeof buf === "string") { return buf; }
    if (!ArrayBuffer.isView(buf)) { throw new ERR_INVALID_ARG_TYPE("buf", ["Buffer", "TypedArray", "DataView"], buf); }
    const st = this[kNativeDecoder];
    const bytes = [...st.pending, ...new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength)];
    const keep = need(this.encoding, bytes);
    st.pending = bytes.slice(bytes.length - keep);
    return __decode(Uint8Array.from(bytes.slice(0, bytes.length - keep)), this.encoding, 0, bytes.length - keep);
  };
  StringDecoder.prototype.end = function end(buf) {
    let ret = "";
    if (buf !== undefined) { ret = this.write(buf); }
    const st = this[kNativeDecoder];
    if (st.pending.length > 0) { ret += __decode(Uint8Array.from(st.pending), this.encoding, 0, st.pending.length); st.pending = []; }
    return ret;
  };
  StringDecoder.prototype.text = function text(buf, offset) { return this.write(buf.subarray(offset)); };
  Object.defineProperties(StringDecoder.prototype, {
    lastChar: { configurable: true, enumerable: true, get() { return Buffer.from(this[kNativeDecoder].pending.concat([0, 0, 0, 0]).slice(0, 4)); } },
    lastNeed: { configurable: true, enumerable: true, get() { return this[kNativeDecoder].pending.length ? 1 : 0; } },
    lastTotal: { configurable: true, enumerable: true, get() { return this[kNativeDecoder].pending.length; } },
  });
  module.exports = { StringDecoder };
});
__defineModule("timers", (module) => {
  module.exports = {
    setTimeout, clearTimeout, setImmediate, clearImmediate, setInterval, clearInterval,
    _unrefActive(item) { item?.unref?.(); }, active(item) { item?.refresh?.(); },
    unenroll: __internalUtil.deprecate((item) => clearTimeout(item), "timers.unenroll() is deprecated. Please use clearTimeout instead.", "DEP0096"),
    enroll: __internalUtil.deprecate((item, msecs) => { item._idleTimeout = msecs; }, "timers.enroll() is deprecated. Please use setTimeout instead.", "DEP0095"),
  };
  __internalUtil.defineLazyProperties(module.exports, "timers/promises", ["promises"], true);
  Object.defineProperty(module.exports, "promises", { enumerable: true, configurable: true, get() { return __nodeRequire("timers/promises"); } });
});
__defineModule("internal/timers", (module) => {
  // What node's `timers/promises` makes its timers with: the timers'.
  module.exports = {
    Timeout: function Timeout(callback, after, args, isRepeat, isRefed) { const t = (isRepeat ? setInterval : setTimeout)(callback, after, ...(args || [])); if (!isRefed) { t.unref(); } return t; },
    Immediate: function Immediate(callback, args) { return setImmediate(callback, ...(args || [])); },
    insert() {},
  };
});
__defineModule("os", (module) => {
  // A machine of no one's: node's `os` with the fixed figures `process` and
  // `navigator` have (one CPU, no memory figures, no network).
  const { codes: { ERR_INVALID_ARG_TYPE } } = __internalErrors;
  const signals = { SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGILL: 4, SIGTRAP: 5, SIGABRT: 6, SIGIOT: 6, SIGBUS: 7, SIGFPE: 8, SIGKILL: 9, SIGUSR1: 10, SIGSEGV: 11, SIGUSR2: 12, SIGPIPE: 13, SIGALRM: 14, SIGTERM: 15, SIGCHLD: 17, SIGSTKFLT: 16, SIGCONT: 18, SIGSTOP: 19, SIGTSTP: 20, SIGTTIN: 21, SIGTTOU: 22, SIGURG: 23, SIGXCPU: 24, SIGXFSZ: 25, SIGVTALRM: 26, SIGPROF: 27, SIGWINCH: 28, SIGIO: 29, SIGPOLL: 29, SIGPWR: 30, SIGSYS: 31 };
  const priority = { PRIORITY_LOW: 19, PRIORITY_BELOW_NORMAL: 10, PRIORITY_NORMAL: 0, PRIORITY_ABOVE_NORMAL: -7, PRIORITY_HIGH: -14, PRIORITY_HIGHEST: -20 };
  const errno = {};
  for (const [n, name] of __uvErrors) { if (n > -200) { errno[name] = -n; } }
  const constants = Object.freeze({ UV_UDP_REUSEADDR: 4, dlopen: Object.freeze({ RTLD_LAZY: 1, RTLD_NOW: 2, RTLD_GLOBAL: 256, RTLD_LOCAL: 0, RTLD_DEEPBIND: 8 }), errno: Object.freeze(errno), signals: Object.freeze(signals), priority: Object.freeze(priority) });
  const fn = (name, f) => { Object.defineProperty(f, "name", { value: name }); f[Symbol.toPrimitive] = () => f(); return f; };
  module.exports = {
    arch: fn("arch", () => "x64"),
    availableParallelism: fn("availableParallelism", () => 1),
    cpus: fn("cpus", () => [{ model: "", speed: 0, times: { user: 0, nice: 0, sys: 0, idle: 0, irq: 0 } }]),
    endianness: fn("endianness", () => "LE"),
    freemem: fn("freemem", () => 0),
    getPriority: fn("getPriority", (pid) => 0),
    homedir: fn("homedir", () => "/"),
    hostname: fn("hostname", () => "localhost"),
    loadavg: fn("loadavg", () => [0, 0, 0]),
    networkInterfaces: fn("networkInterfaces", () => ({})),
    platform: fn("platform", () => "linux"),
    release: fn("release", () => "6.0.0"),
    setPriority: fn("setPriority", (pid, priority) => { if (priority === undefined) { priority = pid; } if (typeof priority !== "number") { throw new ERR_INVALID_ARG_TYPE("priority", "number", priority); } const e = new Error("A system error occurred: uv_os_setpriority returned EACCES (permission denied)"); e.code = "ERR_SYSTEM_ERROR"; throw e; }),
    tmpdir: fn("tmpdir", () => "/tmp"),
    totalmem: fn("totalmem", () => 0),
    type: fn("type", () => "Linux"),
    userInfo: fn("userInfo", (options) => ({ uid: 0, gid: 0, username: "root", homedir: "/", shell: null })),
    uptime: fn("uptime", () => Math.floor(performance.now() / 1000)),
    version: fn("version", () => "#1 SMP"),
    machine: fn("machine", () => "x86_64"),
  };
  Object.defineProperties(module.exports, {
    constants: { configurable: false, enumerable: true, value: constants },
    EOL: { configurable: true, enumerable: true, writable: false, value: "\n" },
    devNull: { configurable: true, enumerable: true, writable: false, value: "/dev/null" },
  });
});
__defineModule("crypto", (module) => {
  // node's crypto: the hashes (`__digest`, the interpreter's md5, sha1 and
  // sha2), HMACs over them, and the logged randomness (`crypto.getRandomValues`).
  const { codes: { ERR_INVALID_ARG_TYPE, ERR_CRYPTO_HASH_FINALIZED, ERR_OUT_OF_RANGE } } = __internalErrors;
  const { validateString, validateFunction, validateNumber, validateInteger } = __nodeRequire("internal/validators");
  const algos = { md5: ["md5", 64], sha1: ["sha1", 64], "sha-1": ["sha1", 64], sha224: ["sha224", 64], "sha-224": ["sha224", 64], sha256: ["sha256", 64], "sha-256": ["sha256", 64], sha384: ["sha384", 128], "sha-384": ["sha384", 128], sha512: ["sha512", 128], "sha-512": ["sha512", 128], rsasha1: ["sha1", 64], "rsa-sha1": ["sha1", 64], "rsa-sha256": ["sha256", 64], "sha512-256": ["sha512_256", 128], "sha512-224": ["sha512_224", 128] };
  const kState = Symbol("kState"), kFinalized = Symbol("kFinalized");
  const toBytes = (data, encoding, name) => {
    if (typeof data === "string") { return Buffer.from(data, encoding || "utf8"); }
    if (ArrayBuffer.isView(data)) { return new Uint8Array(data.buffer, data.byteOffset, data.byteLength); }
    if (data instanceof ArrayBuffer) { return new Uint8Array(data); }
    throw new ERR_INVALID_ARG_TYPE(name, ["string", "Buffer", "TypedArray", "DataView"], data);
  };
  const out = (bytes, encoding) => { const b = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength); return encoding === undefined || encoding === "buffer" ? b : b.toString(encoding); };
  const algorithm = (name) => {
    const a = typeof name === "string" ? algos[name.toLowerCase()] : undefined;
    if (a === undefined) { const e = new Error("Digest method not supported"); e.code = "ERR_OSSL_EVP_UNSUPPORTED"; throw e; }
    return a;
  };
  class Hash {
    constructor(alg, options) { validateString(alg, "algorithm"); this[kState] = { alg: algorithm(alg)[0], chunks: [] }; this[kFinalized] = false; }
    copy() { if (this[kFinalized]) { throw new ERR_CRYPTO_HASH_FINALIZED(); } const h = Object.create(Hash.prototype); h[kState] = { alg: this[kState].alg, chunks: this[kState].chunks.slice() }; h[kFinalized] = false; return h; }
    update(data, encoding) { if (this[kFinalized]) { throw new ERR_CRYPTO_HASH_FINALIZED(); } this[kState].chunks.push(Uint8Array.from(toBytes(data, encoding, "data"))); return this; }
    digest(outputEncoding) {
      if (this[kFinalized]) { throw new ERR_CRYPTO_HASH_FINALIZED(); }
      this[kFinalized] = true;
      return out(__digest(this[kState].alg, Buffer.concat(this[kState].chunks)), outputEncoding);
    }
  }
  class Hmac {
    constructor(alg, key, options) {
      validateString(alg, "hmac");
      const [name, block] = algorithm(alg);
      let k = Uint8Array.from(toBytes(key, undefined, "key"));
      if (k.length > block) { k = __digest(name, k); }
      const pad = (x) => { const p = new Uint8Array(block); for (let i = 0; i < block; i++) { p[i] = (k[i] || 0) ^ x; } return p; };
      this[kState] = { alg: name, inner: pad(0x36), outer: pad(0x5c), chunks: [] };
      this[kFinalized] = false;
    }
    update(data, encoding) { if (this[kFinalized]) { throw new ERR_CRYPTO_HASH_FINALIZED(); } this[kState].chunks.push(Uint8Array.from(toBytes(data, encoding, "data"))); return this; }
    digest(outputEncoding) {
      const st = this[kState];
      if (this[kFinalized]) { return out(new Uint8Array(0), outputEncoding); }
      this[kFinalized] = true;
      const inner = __digest(st.alg, Buffer.concat([st.inner, ...st.chunks]));
      return out(__digest(st.alg, Buffer.concat([st.outer, inner])), outputEncoding);
    }
  }
  function randomBytes(size, callback) {
    validateNumber(size, "size", 0, 2 ** 31 - 1);
    if (callback !== undefined) { validateFunction(callback, "callback"); }
    const buf = Buffer.alloc(size);
    for (let i = 0; i < size; i += 65536) { crypto.getRandomValues(buf.subarray(i, Math.min(size, i + 65536))); }
    if (callback === undefined) { return buf; }
    process.nextTick(callback, null, buf);
  }
  function randomFillSync(buf, offset = 0, size) {
    const b = new Uint8Array(buf.buffer || buf, buf.byteOffset || 0, buf.byteLength);
    const end = size === undefined ? b.length : offset + size;
    for (let i = offset; i < end; i += 65536) { crypto.getRandomValues(b.subarray(i, Math.min(end, i + 65536))); }
    return buf;
  }
  function randomInt(min, max, callback) {
    if (typeof max === "undefined" || typeof max === "function") { callback = max; max = min; min = 0; }
    validateInteger(min, "min");
    validateInteger(max, "max");
    if (max <= min) { throw new ERR_OUT_OF_RANGE("max", `greater than the value of "min" (${min})`, max); }
    const range = max - min;
    const r = Math.floor(Number(randomBytes(6).readUIntBE(0, 6)) / 2 ** 48 * range) + min;
    if (callback === undefined) { return r; }
    validateFunction(callback, "callback");
    process.nextTick(callback, null, r);
  }
  function timingSafeEqual(a, b) {
    if (!ArrayBuffer.isView(a) && !(a instanceof ArrayBuffer)) { throw new ERR_INVALID_ARG_TYPE("buf1", ["ArrayBuffer", "Buffer", "TypedArray", "DataView"], a); }
    if (!ArrayBuffer.isView(b) && !(b instanceof ArrayBuffer)) { throw new ERR_INVALID_ARG_TYPE("buf2", ["ArrayBuffer", "Buffer", "TypedArray", "DataView"], b); }
    const x = toBytes(a), y = toBytes(b);
    if (x.length !== y.length) { throw __nodeError(RangeError, "ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH", "Input buffers must have the same byte length"); }
    let d = 0;
    for (let i = 0; i < x.length; i++) { d |= x[i] ^ y[i]; }
    return d === 0;
  }
  module.exports = {
    createHash: function createHash(algorithm, options) { return new Hash(algorithm, options); },
    createHmac: function createHmac(hmac, key, options) { return new Hmac(hmac, key, options); },
    hash(algorithm, data, outputEncoding = "hex") { validateString(algorithm, "algorithm"); return new Hash(algorithm).update(data).digest(outputEncoding); },
    getHashes() { return ["RSA-SHA1", "RSA-SHA256", "md5", "sha1", "sha224", "sha256", "sha384", "sha512", "sha512-224", "sha512-256"]; },
    randomBytes, randomFillSync, randomInt, timingSafeEqual,
    randomFill(buf, offset, size, callback) { if (typeof offset === "function") { callback = offset; offset = 0; } else if (typeof size === "function") { callback = size; size = undefined; } randomFillSync(buf, offset, size); process.nextTick(callback, null, buf); },
    randomUUID(options) { return crypto.randomUUID(); },
    getRandomValues(array) { return crypto.getRandomValues(array); },
    pseudoRandomBytes: randomBytes,
    prng: randomBytes,
    rng: randomBytes,
    Hash, Hmac,
    constants: {},
    getFips() { return 0; },
  };
  Object.defineProperties(module.exports, {
    webcrypto: { configurable: false, enumerable: true, get() { return crypto; } },
    subtle: { configurable: false, enumerable: true, get() { return crypto.subtle; } },
  });
});
__defineModule("process", (module) => { module.exports = process; });
__defineModule("perf_hooks", (module) => {
  module.exports = { Performance, PerformanceEntry, PerformanceMark, PerformanceMeasure, performance, constants: { NODE_PERFORMANCE_GC_MAJOR: 4, NODE_PERFORMANCE_GC_MINOR: 1, NODE_PERFORMANCE_GC_INCREMENTAL: 8, NODE_PERFORMANCE_GC_WEAKCB: 16, NODE_PERFORMANCE_GC_FLAGS_NO: 0, NODE_PERFORMANCE_GC_FLAGS_CONSTRUCT_RETAINED: 2, NODE_PERFORMANCE_GC_FLAGS_FORCED: 4, NODE_PERFORMANCE_GC_FLAGS_SYNCHRONOUS_PHANTOM_PROCESSING: 8, NODE_PERFORMANCE_GC_FLAGS_ALL_AVAILABLE_GARBAGE: 16, NODE_PERFORMANCE_GC_FLAGS_ALL_EXTERNAL_MEMORY: 32, NODE_PERFORMANCE_GC_FLAGS_SCHEDULE_IDLE: 64 } };
});
__defineModule("console", (module) => { module.exports = console; });
__defineModule("util/types", (module) => { module.exports = __types; });
__defineModule("assert/strict", (module) => { module.exports = __nodeRequire("assert").strict; });
__defineModule("path/posix", (module) => { module.exports = __nodeRequire("path").posix; });
