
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
  // (0034) node's (internal/mime's).
  SafeStringPrototypeSearch: (str, regexp) => { regexp.lastIndex = 0; const match = RegExp.prototype.exec.call(regexp, str); return match ? match.index : -1; },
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
  // (0033) The web streams'.
  ArrayBufferViewGetBuffer: (v) => v.buffer,
  ArrayBufferViewGetByteLength: (v) => v.byteLength,
  ArrayBufferViewGetByteOffset: (v) => v.byteOffset,
  ArrayPrototypePushApply: (a, items) => { a.push(...items); return a.length; },
  ArrayPrototypeUnshiftApply: (a, items) => { a.unshift(...items); return a.length; },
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
// (One regular expression: the longest root first, as the list is.)
const __primordialRoot = new RegExp("^(?:" + __primordialRoots.join("|") + ")");
function __primordial(name) {
  if (Object.hasOwn(__primordialSpecial, name)) { return __primordialSpecial[name]; }
  const m = __primordialRoot.exec(name);
  if (m === null) { return undefined; }
  const root = m[0];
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
  // (0035) As node's: statics are the functions themselves (`ArrayIsArray`
  // is `Array.isArray`), `Promise`'s bound to it.
  if (!proto && typeof v === "function" && C === Promise) { return v.bind(C); }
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
  // (0033) node:stream's, the web streams', messaging's.
  ERR_ARG_NOT_ITERABLE: "%s must be iterable",
  ERR_MISSING_OPTION: "%s is required",
  ERR_MULTIPLE_CALLBACK: "Callback called multiple times",
  ERR_STREAM_ALREADY_FINISHED: "Cannot call %s after a stream was finished",
  ERR_STREAM_CANNOT_PIPE: "Cannot pipe, not readable",
  ERR_STREAM_DESTROYED: "Cannot call %s after a stream was destroyed",
  ERR_STREAM_NULL_VALUES: "May not write null values to stream",
  ERR_STREAM_PREMATURE_CLOSE: "Premature close",
  ERR_STREAM_PUSH_AFTER_EOF: "stream.push() after EOF",
  ERR_STREAM_UNSHIFT_AFTER_END_EVENT: "stream.unshift() after end event",
  ERR_STREAM_WRITE_AFTER_END: "write after end",
  ERR_STREAM_UNABLE_TO_PIPE: "Cannot pipe to a closed or destroyed stream",
  ERR_INTERNAL_ASSERTION(message) {
    const suffix = "This is caused by either a bug in Node.js or incorrect usage of Node.js internals.\nPlease open an issue with this stack trace at https://github.com/nodejs/node/issues\n";
    return message === undefined ? suffix : `${message}\n${suffix}`;
  },
  ERR_INVALID_TUPLE: "%s must be an iterable %s tuple",
  // (0033) crypto's.
  ERR_CRYPTO_CUSTOM_ENGINE_NOT_SUPPORTED: "Custom engines not supported by this OpenSSL",
  ERR_CRYPTO_ECDH_INVALID_FORMAT: "Invalid ECDH format: %s",
  ERR_CRYPTO_ECDH_INVALID_PUBLIC_KEY: "Public key is not valid for specified curve",
  ERR_CRYPTO_ENGINE_UNKNOWN: 'Engine "%s" was not found',
  ERR_CRYPTO_FIPS_FORCED: "Cannot set FIPS mode, it was forced with --force-fips at startup.",
  ERR_CRYPTO_INCOMPATIBLE_KEY: "Incompatible %s: %s",
  ERR_CRYPTO_INCOMPATIBLE_KEY_OPTIONS: "The selected key encoding %s %s.",
  ERR_CRYPTO_INVALID_JWK: "Invalid JWK data",
  ERR_CRYPTO_JWK_UNSUPPORTED_KEY_TYPE: "Unsupported JWK Key Type.",
  ERR_INVALID_MIME_SYNTAX: (production, str, invalidIndex) => `The MIME syntax for a ${production} in "${str}" is invalid` + (invalidIndex !== -1 ? ` at ${invalidIndex}` : ""),
  ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE: "Invalid key object type %s, expected %s.",
  ERR_CRYPTO_INVALID_STATE: "Invalid state for operation %s",
  ERR_CRYPTO_SCRYPT_INVALID_PARAMETER: "Invalid scrypt parameter",
  ERR_CRYPTO_SCRYPT_NOT_SUPPORTED: "Scrypt algorithm not supported",
  ERR_CRYPTO_SIGN_KEY_REQUIRED: "No key provided to sign",
  ERR_INCOMPATIBLE_OPTION_PAIR: 'Option "%s" cannot be used in combination with option "%s"',
  ERR_OPERATION_FAILED: "Operation failed: %s",
  ERR_WORKER_UNSUPPORTED_OPERATION: "%s is not supported in workers",
  ERR_MISSING_PASSPHRASE: "%s",
};
const __errorBases = { ERR_INVALID_ARG_TYPE: TypeError, ERR_INVALID_ARG_VALUE: TypeError, ERR_OUT_OF_RANGE: RangeError, ERR_MISSING_ARGS: TypeError, ERR_INVALID_THIS: TypeError, ERR_PARSE_ARGS_INVALID_OPTION_VALUE: TypeError, ERR_PARSE_ARGS_UNEXPECTED_POSITIONAL: TypeError, ERR_PARSE_ARGS_UNKNOWN_OPTION: TypeError, ERR_INVALID_URL: TypeError, ERR_AMBIGUOUS_ARGUMENT: TypeError, ERR_INVALID_URI: URIError, ERR_INVALID_RETURN_VALUE: TypeError, ERR_INVALID_STATE: Error, ERR_UNHANDLED_ERROR: Error, ERR_INVALID_FILE_URL_PATH: TypeError, ERR_INVALID_FILE_URL_HOST: TypeError, ERR_INVALID_URL_SCHEME: TypeError, ERR_FALSY_VALUE_REJECTION: Error, ERR_UNKNOWN_ENCODING: TypeError, ERR_METHOD_NOT_IMPLEMENTED: Error, ERR_UNKNOWN_SIGNAL: TypeError, ERR_ILLEGAL_CONSTRUCTOR: TypeError, ERR_CONSTRUCT_CALL_REQUIRED: TypeError, ERR_SOCKET_BAD_PORT: RangeError, ERR_INVALID_BUFFER_SIZE: RangeError, ERR_UNKNOWN_BUILTIN_MODULE: Error, ERR_MODULE_NOT_FOUND: Error, ERR_CRYPTO_HASH_FINALIZED: Error, ERR_CRYPTO_HASH_UPDATE_FAILED: Error, ERR_CRYPTO_INVALID_DIGEST: TypeError, ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: TypeError };
Object.assign(__errorBases, { ERR_ARG_NOT_ITERABLE: TypeError, ERR_MISSING_OPTION: TypeError, ERR_STREAM_NULL_VALUES: TypeError, ERR_INVALID_TUPLE: TypeError, ERR_MISSING_PASSPHRASE: TypeError, ERR_CRYPTO_ECDH_INVALID_FORMAT: TypeError, ERR_CRYPTO_INVALID_JWK: TypeError, ERR_CRYPTO_JWK_UNSUPPORTED_KEY_TYPE: TypeError, ERR_INVALID_MIME_SYNTAX: TypeError, ERR_CRYPTO_INVALID_KEY_OBJECT_TYPE: TypeError, ERR_INCOMPATIBLE_OPTION_PAIR: TypeError, ERR_WORKER_UNSUPPORTED_OPERATION: TypeError });
function __formatMessage(msg, args) { if (typeof msg === "function") { return msg(...args); } let i = 0; return msg.replace(/%[sdj%]/g, (m) => (m === "%%" ? "%" : String(args[i++]))); }
// A node error of `code`: `new codes.ERR_X(...args)` (with `RangeError`
// & co. as `codes.ERR_X.RangeError` for codes of several kinds).
// node's errors of a code (`codes.ERR_X`), as node 22 makes them: a class
// of `Base` per code (its `constructor` the base, `code` a field of its
// own), the message the code's made with the arguments (or, `literal`, the
// one given), and node's first line in the stack (`TypeError [ERR_X]: …`:
// the engine's, for what has `Symbol.for("kIsNodeError")`).
const __kIsNodeError = Symbol.for("kIsNodeError");
const __errorClasses = new Map();
function __codeError(key, Base, literal = false) {
  let byBase = __errorClasses.get(key + (literal ? "!" : ""));
  if (byBase === undefined) { byBase = new Map(); __errorClasses.set(key + (literal ? "!" : ""), byBase); }
  if (byBase.has(Base)) { return byBase.get(Base); }
  const msg = __errorMessages[key];
  let NodeError;
  if (literal || typeof msg === "function") {
    NodeError = class NodeError extends Base {
      code = key;
      constructor(...args) {
        super();
        Object.defineProperty(this, "message", { value: literal ? String(args[0]) : Reflect.apply(msg, this, args), enumerable: false, writable: true, configurable: true });
      }
      get ["constructor"]() { return Base; }
      get [__kIsNodeError]() { return true; }
      toString() { return `${this.name} [${key}]: ${this.message}`; }
    };
  } else {
    NodeError = class NodeError extends Base {
      code = key;
      constructor(...args) { super(__formatMessage(msg, args)); }
      get ["constructor"]() { return Base; }
      get [__kIsNodeError]() { return true; }
      toString() { return `${this.name} [${key}]: ${this.message}`; }
    };
  }
  byBase.set(Base, NodeError);
  return NodeError;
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
// node's: what it throws has its stack from the wrapper's caller (the
// frames of node's validators not shown).
function __hideStackFrames(fn) {
  function wrappedFn(...args) {
    try {
      return Reflect.apply(fn, this, args);
    } catch (error) {
      Error.stackTraceLimit && Error.captureStackTrace(error, wrappedFn);
      throw error;
    }
  }
  wrappedFn.withoutStackTrace = fn;
  return wrappedFn;
}
const __internalErrors = {
  codes: __codes, AbortError: __AbortError, hideStackFrames: __hideStackFrames, determineSpecificType: __specificType, formatList: __formatList,
  isErrorStackTraceLimitWritable: () => false, kIsNodeError: __kIsNodeError,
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
  // (0034) With node's `custom` (streams' `pipeline` and `finished` have theirs).
  promisify: Object.assign((f) => __nodeRequire("util").promisify(f), { custom: Symbol.for("nodejs.util.promisify.custom") }),
  deprecate: (f, m, c) => __nodeRequire("util").deprecate(f, m, c),
  lazyDOMException: (m, n) => new DOMException(m, n),
  defineLazyProperties() {},
  join: (a, s) => a.join(s),
  once(callback) { let called = false; return function (...args) { if (called) { return; } called = true; return Reflect.apply(callback, this, args); }; },
  kEmitter: Symbol("kEmitter"),
  // (0034) node's: once per feature.
  emitExperimentalWarning(feature, messagePrefix) {
    const seen = (__internalUtil.experimentalWarnings ??= new Set());
    if (seen.has(feature)) { return; }
    seen.add(feature);
    process.emitWarning(`${messagePrefix ?? ""}${feature} is an experimental feature and might change at any time`, "ExperimentalWarning");
  },
  getConstructorOf(obj) { while (obj) { const d = Object.getOwnPropertyDescriptor(obj, "constructor"); if (d !== undefined && typeof d.value === "function" && d.value.name !== "") { return d.value; } obj = Object.getPrototypeOf(obj); } return null; },
  isError: (e) => e instanceof Error,
  normalizeEncoding: (e) => { const n = __normEncoding(e); return n === "utf16le" ? "utf16le" : n; },
};
// (0035) As node's: its C++'s functions unnamed (of no arguments), its own
// JavaScript's for the typed arrays, `isKeyObject` and `isCryptoKey` its
// crypto's (none is made before that module is loaded).
const __types = {
  isArgumentsObject: (0, (...a) => { const v = a[0]; return Object.prototype.toString.call(v) === "[object Arguments]"; }),
  isArrayBuffer: (0, (...a) => { const v = a[0]; return v instanceof ArrayBuffer; }),
  isAsyncFunction: (0, (...a) => { const v = a[0]; return typeof v === "function" && /^\[object Async(Generator)?Function\]$/.test(Object.prototype.toString.call(v)); }),
  isBigIntObject: (0, (...a) => { const v = a[0]; return typeof v === "object" && v !== null && Object.prototype.toString.call(v) === "[object BigInt]"; }),
  isBooleanObject: (0, (...a) => { const v = a[0]; return v instanceof Boolean; }),
  isDataView: (0, (...a) => { const v = a[0]; return v instanceof DataView; }),
  isDate: (0, (...a) => { const v = a[0]; return v instanceof Date; }),
  isExternal: (0, (...a) => { const v = a[0]; return false; }),
  isGeneratorFunction: (0, (...a) => { const v = a[0]; return typeof v === "function" && /^\[object (Async)?GeneratorFunction\]$/.test(Object.prototype.toString.call(v)); }),
  isGeneratorObject: (0, (...a) => { const v = a[0]; return typeof v === "object" && v !== null && /^\[object (Async)?Generator\]$/.test(Object.prototype.toString.call(v)); }),
  isMap: (0, (...a) => { const v = a[0]; return v instanceof Map; }),
  isMapIterator: (0, (...a) => { const v = a[0]; return typeof v === "object" && v !== null && Object.prototype.toString.call(v) === "[object Map Iterator]"; }),
  isModuleNamespaceObject: (0, (...a) => { const v = a[0]; return typeof v === "object" && v !== null && Object.getPrototypeOf(v) === null && v[Symbol.toStringTag] === "Module" && !Object.isExtensible(v); }),
  isNativeError: (0, (...a) => { const v = a[0]; return v instanceof Error; }),
  isNumberObject: (0, (...a) => { const v = a[0]; return v instanceof Number; }),
  isPromise: (0, (...a) => { const v = a[0]; return v instanceof Promise; }),
  isProxy: (0, (...a) => { const v = a[0]; return false; }),
  isRegExp: (0, (...a) => { const v = a[0]; return v instanceof RegExp; }),
  isSet: (0, (...a) => { const v = a[0]; return v instanceof Set; }),
  isSetIterator: (0, (...a) => { const v = a[0]; return typeof v === "object" && v !== null && Object.prototype.toString.call(v) === "[object Set Iterator]"; }),
  isSharedArrayBuffer: (0, (...a) => { const v = a[0]; return v instanceof SharedArrayBuffer; }),
  isStringObject: (0, (...a) => { const v = a[0]; return v instanceof String; }),
  isSymbolObject: (0, (...a) => { const v = a[0]; return typeof v === "object" && v !== null && Object.prototype.toString.call(v) === "[object Symbol]"; }),
  isWeakMap: (0, (...a) => { const v = a[0]; return v instanceof WeakMap; }),
  isWeakSet: (0, (...a) => { const v = a[0]; return v instanceof WeakSet; }),
  isAnyArrayBuffer: (0, (...a) => { const v = a[0]; return v instanceof ArrayBuffer || v instanceof SharedArrayBuffer; }),
  isBoxedPrimitive: (0, (...a) => { const v = a[0]; return v instanceof Number || v instanceof String || v instanceof Boolean || ((typeof v === "object" && v !== null) && ["[object Symbol]", "[object BigInt]"].includes(Object.prototype.toString.call(v))); }),
  // (0034) node's is `ArrayBuffer.isView` itself.
  isArrayBufferView: ArrayBuffer.isView,
  isTypedArray: function isTypedArray(value) { const v = value; return ArrayBuffer.isView(v) && !(v instanceof DataView); },
  isUint8Array: function isUint8Array(value) { const v = value; return v instanceof Uint8Array; },
  isUint8ClampedArray: function isUint8ClampedArray(value) { const v = value; return v instanceof Uint8ClampedArray; },
  isUint16Array: function isUint16Array(value) { const v = value; return v instanceof Uint16Array; },
  isUint32Array: function isUint32Array(value) { const v = value; return v instanceof Uint32Array; },
  isInt8Array: function isInt8Array(value) { const v = value; return v instanceof Int8Array; },
  isInt16Array: function isInt16Array(value) { const v = value; return v instanceof Int16Array; },
  isInt32Array: function isInt32Array(value) { const v = value; return v instanceof Int32Array; },
  isFloat16Array: function isFloat16Array(value) { const v = value; return false; },
  isFloat32Array: function isFloat32Array(value) { const v = value; return v instanceof Float32Array; },
  isFloat64Array: function isFloat64Array(value) { const v = value; return v instanceof Float64Array; },
  isBigInt64Array: function isBigInt64Array(value) { const v = value; return v instanceof BigInt64Array; },
  isBigUint64Array: function isBigUint64Array(value) { const v = value; return v instanceof BigUint64Array; },
};
Object.defineProperties(__types, {
  isKeyObject: { configurable: false, enumerable: true, writable: false, value: { value(obj) { const m = __moduleCache["internal/crypto/keys"]; return m !== undefined && m.exports.isKeyObject(obj); } }.value },
  isCryptoKey: { configurable: false, enumerable: true, writable: false, value: { value(obj) { const m = __moduleCache["internal/crypto/keys"]; return m !== undefined && m.exports.isCryptoKey(obj); } }.value },
});
// node's own modules run on these (`require("internal/…")`).
const __moduleDefs = { __proto__: null };
const __moduleCache = { __proto__: null };
function __defineModule(id, f) { __moduleDefs[id] = f; }
// node's own code of a module (the host's: `__loadModule`) is compiled when
// first required, run as node runs it (its wrapper's parameters node's).
function __nodeRequire(id) {
  if (id.startsWith("node:")) { id = id.slice(5); }
  if (id in __moduleCache) { return __moduleCache[id].exports; }
  const f = __moduleDefs[id];
  const module = { exports: {} };
  if (f === undefined) {
    const wrapper = __loadModule(id);
    if (wrapper === undefined) { throw new Error(`Cannot find module '${id}'`); }
    __moduleCache[id] = module;
    wrapper(module.exports, __nodeRequire, module, process, __internalBinding, __primordials);
    return module.exports;
  }
  __moduleCache[id] = module;
  f(module, module.exports, __nodeRequire, __primordials, process);
  return module.exports;
}
__defineModule("internal/errors", (module) => { module.exports = __internalErrors; });
__defineModule("internal/util", (module) => { module.exports = __internalUtil; });
__defineModule("internal/util/types", (module) => { module.exports = __types; });
__defineModule("internal/util/colors", (module) => { module.exports = { blue: "", green: "", white: "", yellow: "", red: "", gray: "", clear: "", reset: "", hasColors: false, shouldColorize: () => false, refresh() {} }; });
__defineModule("internal/constants", (module) => { module.exports = { CHAR_UPPERCASE_A: 65, CHAR_LOWERCASE_A: 97, CHAR_UPPERCASE_Z: 90, CHAR_LOWERCASE_Z: 122, CHAR_DOT: 46, CHAR_FORWARD_SLASH: 47, CHAR_BACKWARD_SLASH: 92, CHAR_COLON: 58, CHAR_QUESTION_MARK: 63, CHAR_UNDERSCORE: 95, CHAR_LINE_FEED: 10, CHAR_CARRIAGE_RETURN: 13, CHAR_TAB: 9, CHAR_FORM_FEED: 12, CHAR_EXCLAMATION_MARK: 33, CHAR_HASH: 35, CHAR_SPACE: 32, CHAR_NO_BREAK_SPACE: 160, CHAR_ZERO_WIDTH_NOBREAK_SPACE: 65279, CHAR_LEFT_SQUARE_BRACKET: 91, CHAR_RIGHT_SQUARE_BRACKET: 93, CHAR_LEFT_ANGLE_BRACKET: 60, CHAR_RIGHT_ANGLE_BRACKET: 62, CHAR_LEFT_CURLY_BRACKET: 123, CHAR_RIGHT_CURLY_BRACKET: 125, CHAR_HYPHEN_MINUS: 45, CHAR_PLUS: 43, CHAR_DOUBLE_QUOTE: 34, CHAR_SINGLE_QUOTE: 39, CHAR_PERCENT: 37, CHAR_SEMICOLON: 59, CHAR_CIRCUMFLEX_ACCENT: 94, CHAR_GRAVE_ACCENT: 96, CHAR_AT: 64, CHAR_AMPERSAND: 38, CHAR_EQUAL: 61, CHAR_0: 48, CHAR_9: 57 }; });
// (0035) node's default ciphers' list its option's value.
__defineModule("internal/options", (module) => { module.exports = { getOptionValue: (option) => (option === "--tls-cipher-list" ? __cryptoConstants.defaultCoreCipherList : false) }; });
// node's names of its modules (`import … from "node:x"`, `"x"`).
const __builtinNames = ["_http_agent", "_http_client", "_http_common", "_http_incoming", "_http_outgoing", "_http_server", "_stream_duplex", "_stream_passthrough", "_stream_readable", "_stream_transform", "_stream_wrap", "_stream_writable", "_tls_common", "_tls_wrap", "assert", "assert/strict", "async_hooks", "buffer", "child_process", "cluster", "console", "constants", "crypto", "dgram", "diagnostics_channel", "dns", "dns/promises", "domain", "events", "fs", "fs/promises", "http", "http2", "https", "inspector", "inspector/promises", "module", "net", "os", "path", "path/posix", "path/win32", "perf_hooks", "process", "punycode", "querystring", "readline", "readline/promises", "repl", "stream", "stream/consumers", "stream/promises", "stream/web", "string_decoder", "sys", "timers", "timers/promises", "tls", "trace_events", "tty", "url", "util", "util/types", "v8", "vm", "wasi", "worker_threads", "zlib"];
const __scriptModules = ["_stream_duplex", "_stream_passthrough", "_stream_readable", "_stream_transform", "_stream_writable", "assert", "assert/strict", "buffer", "console", "crypto", "events", "os", "path", "path/posix", "perf_hooks", "process", "querystring", "stream", "stream/consumers", "stream/promises", "stream/web", "string_decoder", "timers", "timers/promises", "url", "util", "util/types"];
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
    throw new (__codeError("ERR_UNKNOWN_BUILTIN_MODULE", Error))(`node:${id} (scripts have no file system, network, processes or threads: their modules are ${__scriptModules.map((m) => "node:" + m).join(", ")})`);
  }
  if (specifier.startsWith("node:")) { throw new (__codeError("ERR_UNKNOWN_BUILTIN_MODULE", Error))(specifier); }
  if (/^(\.{0,2}\/|file:|data:|https?:)/.test(specifier)) {
    throw new (__codeError("ERR_MODULE_NOT_FOUND", Error, true))(`Cannot find module '${specifier.startsWith("/") ? specifier : "/" + specifier.replace(/^\.\.?\//, "")}' imported from /script.mjs (a script has no files to import)`);
  }
  throw new (__codeError("ERR_MODULE_NOT_FOUND", Error, true))(`Cannot find package '${specifier}' imported from /script.mjs (a script has no packages: only node's modules ${__scriptModules.map((m) => "node:" + m).join(", ")})`);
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
// A module's `import.meta`, as node 22's for a script at `/script.mjs`
// (`resolve` node's own function, its loader the prelude's: node's modules
// and URLs resolve, packages don't).
const __importMeta = (() => {
  const defaultParentURL = "file:///script.mjs";
  const allowParentURL = false;
  const loader = {
    resolveSync(specifier, parentURL) {
      if (typeof specifier !== "string") { specifier = String(specifier); }
      const id = specifier.startsWith("node:") ? specifier.slice(5) : specifier;
      if (__builtinNames.includes(id) || __scriptModules.includes(id)) { return { url: "node:" + id }; }
      if (specifier.startsWith("node:")) { throw new (__codeError("ERR_UNKNOWN_BUILTIN_MODULE", Error))(specifier); }
      if (/^(\.{0,2}\/)/.test(specifier) || URL.canParse(specifier)) { return { url: new URL(specifier, parentURL).href }; }
      throw new (__codeError("ERR_MODULE_NOT_FOUND", Error, true))(`Cannot find package '${specifier}' imported from /script.mjs`);
    },
  };
  const meta = Object.create(null);
  meta.dirname = "/";
  meta.filename = "/script.mjs";
  meta.main = true;
  meta.resolve = function resolve(specifier, parentURL = defaultParentURL) {
    let url;

    if (!allowParentURL) {
      parentURL = defaultParentURL;
    }

    try {
      ({ url } = loader.resolveSync(specifier, parentURL));
      return url;
    } catch (error) {
      switch (error?.code) {
        case 'ERR_UNSUPPORTED_DIR_IMPORT':
        case 'ERR_MODULE_NOT_FOUND':
          ({ url } = error);
          if (url) {
            return url;
          }
      }
      throw error;
    }
  };
  meta.url = defaultParentURL;
  return meta;
})();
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
  if (o.colors) { o.__styles = __styles(); }
  return __inspect(value, o.depth === undefined ? 2 : o.depth === null ? Infinity : o.depth, o);
}
Object.defineProperty(__utilInspect, "name", { value: "inspect" });
__utilInspect.custom = __custom;
const __inspectDefaults = { showHidden: false, depth: 2, colors: false, customInspect: true, showProxy: false, maxArrayLength: 100, maxStringLength: 10000, breakLength: 80, compact: 3, sorted: false, getters: false, numericSeparator: false };
const __inspectDefaultOptions = { ...__inspectDefaults };
// node's accessor: its object changed in place (a script's assignment too).
Object.defineProperty(__utilInspect, "defaultOptions", {
  get() { return __inspectDefaultOptions; },
  set(options) { __nodeRequire("internal/validators").validateObject(options, "options"); return Object.assign(__inspectDefaultOptions, options); },
  // (0035) As node's: neither enumerable nor configurable.
  enumerable: false, configurable: false,
});
// The colours each style has now (`util.inspect.styles` and `colors`, a
// script may change them), as the engine's inspection takes them.
function __styles() {
  const out = { __proto__: null };
  for (const k of Object.keys(__utilInspect.styles)) {
    const c = __utilInspect.colors[__utilInspect.styles[k]];
    if (c !== undefined) { out[k] = ["\u001b[" + c[0] + "m", "\u001b[" + c[1] + "m"]; }
  }
  return out;
}
// What `console.log` and `util.format` write: with
// `util.inspect.defaultOptions` when a script changed them.
function __consoleFormat(...xs) {
  const d = __inspectDefaultOptions;
  for (const k in __inspectDefaults) {
    if (d[k] !== __inspectDefaults[k]) {
      const o = { ...d };
      if (o.colors) { o.__styles = __styles(); }
      return __formatWith(o, ...xs);
    }
  }
  return __format(...xs);
}
__utilInspect.colors = Object.assign({ __proto__: null }, { reset: [0, 0], bold: [1, 22], dim: [2, 22], italic: [3, 23], underline: [4, 24], blink: [5, 25], inverse: [7, 27], hidden: [8, 28], strikethrough: [9, 29], doubleunderline: [21, 24], black: [30, 39], red: [31, 39], green: [32, 39], yellow: [33, 39], blue: [34, 39], magenta: [35, 39], cyan: [36, 39], white: [37, 39], bgBlack: [40, 49], bgRed: [41, 49], bgGreen: [42, 49], bgYellow: [43, 49], bgBlue: [44, 49], bgMagenta: [45, 49], bgCyan: [46, 49], bgWhite: [47, 49], framed: [51, 54], overlined: [53, 55], gray: [90, 39], redBright: [91, 39], greenBright: [92, 39], yellowBright: [93, 39], blueBright: [94, 39], magentaBright: [95, 39], cyanBright: [96, 39], whiteBright: [97, 39], bgGray: [100, 49], bgRedBright: [101, 49], bgGreenBright: [102, 49], bgYellowBright: [103, 49], bgBlueBright: [104, 49], bgMagentaBright: [105, 49], bgCyanBright: [106, 49], bgWhiteBright: [107, 49] });
// node's aliases of its colours (not listed).
for (const [target, alias] of [["gray", "grey"], ["gray", "blackBright"], ["bgGray", "bgGrey"], ["bgGray", "bgBlackBright"], ["dim", "faint"], ["strikethrough", "crossedout"], ["strikethrough", "strikeThrough"], ["strikethrough", "crossedOut"], ["hidden", "conceal"], ["inverse", "swapColors"], ["inverse", "swapcolors"], ["doubleunderline", "doubleUnderline"]]) {
  Object.defineProperty(__utilInspect.colors, alias, { __proto__: null, get() { return this[target]; }, set(value) { this[target] = value; }, configurable: true, enumerable: false });
}
__utilInspect.styles = Object.assign({ __proto__: null }, { special: "cyan", number: "yellow", bigint: "yellow", boolean: "yellow", undefined: "grey", null: "bold", string: "green", symbol: "green", date: "magenta", regexp: "red", module: "underline" });
const __ansi = new RegExp("[\\u001B\\u009B][[\\]()#;?]*(?:(?:(?:(?:;[-a-zA-Z\\d\\/\\#&.:=?%@~_]+)*|[a-zA-Z\\d]+(?:;[-a-zA-Z\\d\\/\\#&.:=?%@~_]*)*)?(?:\\u0007|\\u001B\\u005C|\\u009C))|(?:(?:\\d{1,4}(?:;\\d{0,4})*)?[\\dA-PR-TZcf-ntqry=><~]))", "g");
__defineModule("internal/util/inspect", (module) => {
  module.exports = {
    // (0035) node's `function`s.
    inspect: __utilInspect, format: function format(...args) { return __consoleFormat(...args); }, formatWithOptions: function formatWithOptions(inspectOptions, ...args) {
      __nodeRequire("internal/validators").validateObject(inspectOptions, "inspectOptions", __nodeRequire("internal/validators").kValidateObjectAllowArray);
      const o = { ...__inspectDefaultOptions, ...inspectOptions };
      if (o.colors) { o.__styles = __styles(); }
      return __formatWith(o, ...args);
    },
    stripVTControlCharacters: function stripVTControlCharacters(str) { __nodeRequire("internal/validators").validateString(str, "str"); return str.replace(__ansi, ""); },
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
  deprecate: function deprecate(fn, msg, code, useEmitSync, modifyPrototype = true) {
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
  promisify: function promisify(original) {
    __nodeRequire("internal/validators").validateFunction(original, "original");
    const kCustom = Symbol.for("nodejs.util.promisify.custom");
    if (original[kCustom]) {
      const fn = original[kCustom];
      __nodeRequire("internal/validators").validateFunction(fn, "util.promisify.custom");
      return Object.defineProperty(fn, kCustom, { value: fn, enumerable: false, writable: false, configurable: true });
    }
    // (0033) Results named by `customPromisifyArgs` (crypto's key pairs).
    const argumentNames = original[__internalUtil.customPromisifyArgs];
    function fn(...args) {
      return new Promise((resolve, reject) => {
        args.push((err, ...values) => {
          if (err) { return reject(err); }
          if (argumentNames !== undefined && values.length > 1) { const obj = {}; for (let i = 0; i < argumentNames.length; i++) { obj[argumentNames[i]] = values[i]; } resolve(obj); } else { resolve(values[0]); }
        });
        if (Reflect.apply(original, this, args) instanceof Promise) { process.emitWarning("Calling promisify on a function that returns a Promise is likely a mistake.", "DeprecationWarning", "DEP0174"); }
      });
    }
    try { Object.setPrototypeOf(fn, Object.getPrototypeOf(original)); } catch {}
    Object.defineProperty(fn, kCustom, { value: fn, enumerable: false, writable: false, configurable: true });
    return Object.defineProperties(fn, Object.getOwnPropertyDescriptors(original));
  },
  getSystemErrorMap: function getSystemErrorMap() { return new Map(__uvErrors.map(([n, name, m]) => [n, [name, m]])); },
  getSystemErrorName: function getSystemErrorName(err) { const e = __uvErrors.find((x) => x[0] === err); return e ? e[1] : `Unknown system error ${err}`; },
  getSystemErrorMessage: function getSystemErrorMessage(err) { const e = __uvErrors.find((x) => x[0] === err); return e ? e[2] : `Unknown system error ${err}`; },
  // (0034) node's: once read (or set), a data property of the value.
  defineLazyProperties(target, id, keys, enumerable = true) {
    for (const key of keys) {
      const set = { [`set ${key}`](value) { Object.defineProperty(target, key, { writable: true, value }); } }[`set ${key}`];
      const get = { [`get ${key}`]() { const value = __nodeRequire(id)[key]; set(value); return value; } }[`get ${key}`];
      Object.defineProperty(target, key, { enumerable, configurable: true, get, set });
    }
  },
  setOwnProperty(obj, key, value) { return Object.defineProperty(obj, key, { configurable: true, enumerable: true, value, writable: true }); },
  SymbolDispose: Symbol.dispose, SymbolAsyncDispose: Symbol.asyncDispose,
  // (0033) What node's crypto needs of it.
  assertCrypto() {},
  cachedResult(fn) { let result; return () => { if (result === undefined) { result = fn(); } return result.slice(); }; },
  filterDuplicateStrings(items, low) { const map = new Map(); for (let i = 0; i < items.length; i++) { const item = items[i]; const key = item.toLowerCase(); if (low) { map.set(key, key); } else { map.set(key, item); } } return [...map.values()].sort(); },
  customPromisifyArgs: Symbol("customPromisifyArgs"),
  encodingsMap: { __proto__: null, utf8: 1, "utf-8": 1, ucs2: 2, "ucs-2": 2, utf16le: 2, "utf-16le": 2, latin1: 3, binary: 3, base64: 4, base64url: 5, hex: 6, ascii: 7, buffer: 0 },
  isPendingDeprecation: () => false,
  getDeprecationWarningEmitter: (code, msg, deprecated, useEmitSync, shouldEmitWarning = () => true) => { const emit = __deprecationEmitter(code, msg, deprecated); return function () { if (shouldEmitWarning()) { emit(); } }; },
});
// (0035) node's `promisify.custom`.
__internalUtil.promisify.custom = Symbol.for("nodejs.util.promisify.custom");
const __uvErrors = [[-7, "E2BIG", "argument list too long"], [-13, "EACCES", "permission denied"], [-98, "EADDRINUSE", "address already in use"], [-99, "EADDRNOTAVAIL", "address not available"], [-11, "EAGAIN", "resource temporarily unavailable"], [-9, "EBADF", "bad file descriptor"], [-16, "EBUSY", "resource busy or locked"], [-125, "ECANCELED", "operation canceled"], [-103, "ECONNABORTED", "software caused connection abort"], [-111, "ECONNREFUSED", "connection refused"], [-104, "ECONNRESET", "connection reset by peer"], [-17, "EEXIST", "file already exists"], [-14, "EFAULT", "bad address in system call argument"], [-27, "EFBIG", "file too large"], [-113, "EHOSTUNREACH", "host is unreachable"], [-4, "EINTR", "interrupted system call"], [-22, "EINVAL", "invalid argument"], [-5, "EIO", "i/o error"], [-21, "EISDIR", "illegal operation on a directory"], [-40, "ELOOP", "too many symbolic links encountered"], [-24, "EMFILE", "too many open files"], [-36, "ENAMETOOLONG", "name too long"], [-100, "ENETDOWN", "network is down"], [-101, "ENETUNREACH", "network is unreachable"], [-23, "ENFILE", "file table overflow"], [-19, "ENODEV", "no such device"], [-2, "ENOENT", "no such file or directory"], [-12, "ENOMEM", "not enough memory"], [-28, "ENOSPC", "no space left on device"], [-38, "ENOSYS", "function not implemented"], [-107, "ENOTCONN", "socket is not connected"], [-20, "ENOTDIR", "not a directory"], [-39, "ENOTEMPTY", "directory not empty"], [-88, "ENOTSOCK", "socket operation on non-socket"], [-95, "ENOTSUP", "operation not supported on socket"], [-1, "EPERM", "operation not permitted"], [-32, "EPIPE", "broken pipe"], [-30, "EROFS", "read-only file system"], [-29, "ESPIPE", "invalid seek"], [-3, "ESRCH", "no such process"], [-110, "ETIMEDOUT", "connection timed out"], [-26, "ETXTBSY", "text file is busy"], [-18, "EXDEV", "cross-device link not permitted"], [-4094, "UNKNOWN", "unknown error"], [-4095, "EOF", "end of file"]];
// A script's `NODE_DEBUG` is empty: nothing is enabled (node's logger, its
// `enabled` an accessor).
__defineModule("internal/util/debuglog", (module) => {
  function debuglog(set, cb) {
    function debug(...args) {}
    let enabled;
    let test = () => {
      enabled = false;
      test = () => enabled;
      return enabled;
    };
    const logger = (...args) => {
      if (enabled === false) return;
      return debug(...args);
    };
    Object.defineProperty(logger, "enabled", {
      __proto__: null,
      get() {
        return test();
      },
      configurable: true,
      enumerable: true,
    });
    return logger;
  }
  module.exports = { debuglog, debugWithTimer: () => () => {} };
});
__defineModule("internal/abort_controller", (module) => {
  module.exports = {
    AbortController, AbortSignal,
    transferableAbortSignal: function transferableAbortSignal(signal) { return signal; }, transferableAbortController: function transferableAbortController() { return new AbortController(); },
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
__defineModule("internal/process/task_queues", (module) => { module.exports = { queueMicrotask }; });
// What node's `EventEmitterAsyncResource` is made of (scripts don't import
// `async_hooks`: its ids are the run's own).
let __asyncIds = 1;
__defineModule("async_hooks", (module) => {
  class AsyncResource {
    #asyncId; #triggerAsyncId;
    constructor(type, opts = {}) {
      __nodeRequire("internal/validators").validateString(type, "type");
      this.#triggerAsyncId = (typeof opts === "number" ? opts : opts?.triggerAsyncId) ?? 1;
      this.#asyncId = ++__asyncIds;
    }
    runInAsyncScope(fn, thisArg, ...args) { return Reflect.apply(fn, thisArg, args); }
    emitDestroy() { return this; }
    asyncId() { return this.#asyncId; }
    triggerAsyncId() { return this.#triggerAsyncId; }
    bind(fn, thisArg) { const bound = (...args) => this.runInAsyncScope(fn, thisArg, ...args); return bound; }
    static bind(fn, type, thisArg) { return new AsyncResource(type || fn.name || "bound-anonymous-fn").bind(fn, thisArg); }
  }
  module.exports = { AsyncResource };
});
__defineModule("internal/fixed_queue", (module) => {
  module.exports = class FixedQueue {
    constructor() { this.items = []; }
    isEmpty() { return this.items.length === 0; }
    push(x) { this.items.push(x); }
    shift() { return this.items.shift(); }
  };
});
__defineModule("internal/event_target", (module) => { module.exports = { isEventTarget: __isEventTarget, kEvents: __kEvents, kResistStopPropagation: __kResistStopPropagation, kWeakHandler: __kWeakHandler, Event, EventTarget }; });
__defineModule("internal/events/symbols", (module) => { module.exports = { kFirstEventParam: Symbol("nodejs.kFirstEventParam") }; });
__defineModule("internal/encoding", (module) => { module.exports = { TextEncoder, TextDecoder }; });
// (0034) `internal/mime` and `internal/util/diff` are node's own (host modules).
__defineModule("internal/util/trace_sigint", (module) => { module.exports = { setTraceSigInt: function setTraceSigInt(enable) {} }; });
__defineModule("internal/assert", (module) => {
  function assert(value, message) { if (!value) { throw new __codes.ERR_INTERNAL_ASSERTION(message); } }
  assert.fail = (message) => { throw new __codes.ERR_INTERNAL_ASSERTION(message); };
  module.exports = assert;
});
// (0033) What node's streams need of its internals: transfers, the blob
// and buffer internals, and the bindings (`internalBinding(name)`).
__defineModule("internal/worker/js_transferable", (module) => {
  module.exports = {
    kClone: Symbol("messaging_clone_symbol"), kDeserialize: Symbol("messaging_deserialize_symbol"), kTransfer: Symbol("messaging_transfer_symbol"), kTransferList: Symbol("messaging_transfer_list_symbol"),
    markTransferMode() {}, structuredClone,
  };
});
__defineModule("internal/worker/io", (module) => { module.exports = __nodeRequire("internal/messaging"); });
__defineModule("internal/blob", (module) => { module.exports = { Blob, isBlob: (o) => o instanceof Blob }; });
__defineModule("internal/buffer", (module) => { module.exports = { FastBuffer: __FastBuffer }; });
// (0033) What undici's Headers and FormData load of what needs a machine.
__defineModule("internal/deps/undici/machine/http", (module) => { module.exports = { IncomingMessage: class IncomingMessage {}, STATUS_CODES: {} }; });
__defineModule("internal/deps/undici/machine/net", (module) => { module.exports = { isIP: (s) => (/^\d{1,3}(\.\d{1,3}){3}$/.test(s) ? 4 : /^[0-9a-f:]+$/i.test(s) && s.includes(":") ? 6 : 0) }; });
__defineModule("internal/deps/undici/machine/zlib", (module) => { module.exports = { constants: {} }; });
__defineModule("internal/deps/undici/machine/worker_threads", (module) => { module.exports = { markAsUncloneable() {} }; });
for (const m of ["stream", "querystring", "events", "perf_hooks", "crypto"]) { __defineModule(`internal/deps/undici/machine/${m}`, (module) => { module.exports = __nodeRequire(m); }); }
// (0033) node's `crypto.constants` (OpenSSL 3's figures).
const __cryptoConstants = { OPENSSL_VERSION_NUMBER: 811597888, SSL_OP_ALL: 2147485776, SSL_OP_ALLOW_NO_DHE_KEX: 1024, SSL_OP_ALLOW_UNSAFE_LEGACY_RENEGOTIATION: 262144, SSL_OP_CIPHER_SERVER_PREFERENCE: 4194304, SSL_OP_CISCO_ANYCONNECT: 32768, SSL_OP_COOKIE_EXCHANGE: 8192, SSL_OP_CRYPTOPRO_TLSEXT_BUG: 2147483648, SSL_OP_DONT_INSERT_EMPTY_FRAGMENTS: 2048, SSL_OP_LEGACY_SERVER_CONNECT: 4, SSL_OP_NO_COMPRESSION: 131072, SSL_OP_NO_ENCRYPT_THEN_MAC: 524288, SSL_OP_NO_QUERY_MTU: 4096, SSL_OP_NO_RENEGOTIATION: 1073741824, SSL_OP_NO_SESSION_RESUMPTION_ON_RENEGOTIATION: 65536, SSL_OP_NO_SSLv2: 0, SSL_OP_NO_SSLv3: 33554432, SSL_OP_NO_TICKET: 16384, SSL_OP_NO_TLSv1: 67108864, SSL_OP_NO_TLSv1_1: 268435456, SSL_OP_NO_TLSv1_2: 134217728, SSL_OP_NO_TLSv1_3: 536870912, SSL_OP_PRIORITIZE_CHACHA: 2097152, SSL_OP_TLS_ROLLBACK_BUG: 8388608, ENGINE_METHOD_RSA: 1, ENGINE_METHOD_DSA: 2, ENGINE_METHOD_DH: 4, ENGINE_METHOD_RAND: 8, ENGINE_METHOD_EC: 2048, ENGINE_METHOD_CIPHERS: 64, ENGINE_METHOD_DIGESTS: 128, ENGINE_METHOD_PKEY_METHS: 512, ENGINE_METHOD_PKEY_ASN1_METHS: 1024, ENGINE_METHOD_ALL: 65535, ENGINE_METHOD_NONE: 0, DH_CHECK_P_NOT_SAFE_PRIME: 2, DH_CHECK_P_NOT_PRIME: 1, DH_UNABLE_TO_CHECK_GENERATOR: 4, DH_NOT_SUITABLE_GENERATOR: 8, RSA_PKCS1_PADDING: 1, RSA_NO_PADDING: 3, RSA_PKCS1_OAEP_PADDING: 4, RSA_X931_PADDING: 5, RSA_PKCS1_PSS_PADDING: 6, RSA_PSS_SALTLEN_DIGEST: -1, RSA_PSS_SALTLEN_MAX_SIGN: -2, RSA_PSS_SALTLEN_AUTO: -2, defaultCoreCipherList: "TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:TLS_AES_128_GCM_SHA256:ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-AES256-GCM-SHA384:DHE-RSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-SHA256:DHE-RSA-AES128-SHA256:ECDHE-RSA-AES256-SHA384:DHE-RSA-AES256-SHA384:ECDHE-RSA-AES256-SHA256:DHE-RSA-AES256-SHA256:HIGH:!aNULL:!eNULL:!EXPORT:!DES:!RC4:!MD5:!PSK:!SRP:!CAMELLIA", TLS1_VERSION: 769, TLS1_1_VERSION: 770, TLS1_2_VERSION: 771, TLS1_3_VERSION: 772, POINT_CONVERSION_COMPRESSED: 2, POINT_CONVERSION_UNCOMPRESSED: 4, POINT_CONVERSION_HYBRID: 6 };
__cryptoConstants.defaultCipherList = __cryptoConstants.defaultCoreCipherList;
// (0033) No zlib: node:stream/web has no CompressionStream or DecompressionStream.
__defineModule("internal/webstreams/compression", (module) => { module.exports = {}; });
__defineModule("internal/v8/startup_snapshot", (module) => { module.exports = { namespace: { addSerializeCallback() {}, addDeserializeCallback() {}, isBuildingSnapshot: () => false } }; });
__defineModule("internal/worker", (module) => { module.exports = { ownsProcessState: true, isMainThread: true }; });
__defineModule("internal/tls/common", (module) => { module.exports = { translatePeerCertificate: (c) => c }; });
const __bindings = {
  messaging: () => ({ DOMException }),
  buffer: () => ({ copyArrayBuffer(dest, destOffset, src, srcOffset, len) { new Uint8Array(dest, destOffset, len).set(new Uint8Array(src, srcOffset, len)); } }),
  util: () => ({ constants: { kPending: 0, kFulfilled: 1, kRejected: 2 }, getPromiseDetails(p) { const s = __promiseState(p); return s === undefined ? undefined : [s === "pending" ? 0 : s === "fulfilled" ? 1 : 2]; } }),
  stream_wrap: () => ({ streamBaseState: [], kReadBytesOrError: 0, kLastWriteWasAsync: 0 }),
  uv: () => ({ UV_EOF: -4095 }),
  // (0035) crypto's as node's binding has them: of no prototype, read-only.
  constants: () => {
    const crypto = Object.create(null);
    for (const k of Object.keys(__cryptoConstants)) { if (k !== "defaultCipherList") { Object.defineProperty(crypto, k, { value: __cryptoConstants[k], writable: false, enumerable: true, configurable: false }); } }
    return { zlib: {}, crypto, os: { signals: {} } };
  },
  crypto: () => __nodeRequire("internal/crypto/binding"),
};
const __bindingCache = { __proto__: null };
function __internalBinding(name) {
  if (!(name in __bindingCache)) { __bindingCache[name] = __bindings[name](); }
  return __bindingCache[name];
}
__defineModule("internal/assert/calltracker", (module) => {
  module.exports = class CallTracker { constructor() { throw new Error("assert.CallTracker is not available in scripts"); } };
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
// node 22.23.3's `util.parseEnv` (its C++ `Dotenv::ParseContent`, as JavaScript).
function __parseEnv(input) {
  const store = {};
  const trim = (s) => s.replace(/^[ \t\n]+|[ \t\n]+$/g, "");
  let content = trim(input.replace(/\r/g, ""));
  while (content.length > 0) {
    if (content[0] === "\n" || content[0] === "#") {
      const nl = content.indexOf("\n");
      content = nl !== -1 ? content.slice(nl + 1) : "";
      continue;
    }
    const eq = content.search(/[=\n]/);
    if (eq === -1 || content[eq] === "\n") {
      const nl = content.indexOf("\n");
      if (nl !== -1) { content = trim(content.slice(nl + 1)); continue; }
      break;
    }
    let key = content.slice(0, eq);
    content = content.slice(eq + 1);
    key = trim(key);
    if (content.length === 0 || content[0] === "\n") { store[key] = ""; continue; }
    content = trim(content);
    if (key.length === 0) {
      const nl = content.indexOf("\n");
      if (nl !== -1) { content = trim(content.slice(nl + 1)); continue; }
      break;
    }
    if (key.startsWith("export ")) { key = trim(key.slice(7)); }
    if (content.length === 0 || content[0] === "\n") { store[key] = ""; continue; }
    content = trim(content);
    if (content[0] === '"') {
      const close = content.indexOf('"', 1);
      if (close !== -1) {
        store[key] = content.slice(1, close).replaceAll("\\n", "\n");
        const nl = content.indexOf("\n", close + 1);
        content = nl !== -1 ? content.slice(nl + 1) : "";
        continue;
      }
    }
    if (content[0] === "'" || content[0] === '"' || content[0] === "`") {
      const close = content.indexOf(content[0], 1);
      if (close === -1) {
        const nl = content.indexOf("\n");
        if (nl !== -1) { store[key] = content.slice(0, nl); content = content.slice(nl); }
        else { store[key] = content; break; }
      } else {
        store[key] = content.slice(1, close);
        const nl = content.indexOf("\n", close + 1);
        content = nl !== -1 ? content.slice(nl + 1) : "";
      }
    } else {
      const nl = content.indexOf("\n");
      if (nl !== -1) {
        let value = content.slice(0, nl);
        const h = value.indexOf("#");
        if (h !== -1) { value = value.slice(0, h); }
        store[key] = trim(value);
        content = content.slice(nl + 1);
      } else {
        let value = content;
        const h = value.indexOf("#");
        if (h !== -1) { value = content.slice(0, h); }
        store[key] = trim(value);
        content = "";
      }
    }
    content = trim(content);
  }
  // node's store is a C++ `std::map`: its keys in byte order.
  const out = {};
  for (const k of Object.keys(store).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))) { out[k] = store[k]; }
  return out;
}
// node's `util.getCallSites`: the frames below node's own (its `getCallSites`),
// as V8's call sites name them (a script's `scriptName` its module's URL,
// `scriptId` the one node's main module has).
function __getCallSites(frameCount) {
  const lines = new Error().stack.split("\n").slice(1);
  while (lines.length > 0 && /\(node:[^)]*\)$|^\s*at node:/.test(lines[0])) { lines.shift(); }
  return lines.slice(0, frameCount).map((l) => {
    const m = /^\s*at (?:(.*?) \()?(.*?):(\d+):(\d+)\)?$/.exec(l) || [];
    let name = (m[1] || "").replace(/^async /, "").replace(/^new /, "").replace(/ \[as [^\]]*\]$/, "");
    if (name.includes(".") && !name.startsWith("<")) { name = name.slice(name.lastIndexOf(".") + 1); }
    if (name === "<anonymous>") { name = ""; }
    const file = m[2] || "";
    const script = file === "script";
    return { __proto__: null, functionName: name, scriptId: script ? "86" : "0", scriptName: script ? "file:///script.mjs" : file, lineNumber: Number(m[3]) || 0, columnNumber: Number(m[4]) || 0, column: Number(m[4]) || 0 };
  });
}
__defineModule("timers", (module) => {
  module.exports = {
    setTimeout, clearTimeout, setImmediate, clearImmediate, setInterval, clearInterval,
    // (0035) node's, deprecated as its.
    _unrefActive: __internalUtil.deprecate(function unrefActive(item) { item?.unref?.(); }, "timers._unrefActive() is deprecated. Please use timeout.refresh() instead.", "DEP0127"),
    active: __internalUtil.deprecate(function active(item) { item?.refresh?.(); }, "timers.active() is deprecated. Please use timeout.refresh() instead.", "DEP0126"),
    unenroll: __internalUtil.deprecate(function unenroll(item) { clearTimeout(item); }, "timers.unenroll() is deprecated. Please use clearTimeout instead.", "DEP0096"),
    enroll: __internalUtil.deprecate(function enroll(item, msecs) { item._idleTimeout = msecs; }, "timers.enroll() is deprecated. Please use setTimeout instead.", "DEP0095"),
  };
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
__defineModule("process", (module) => { module.exports = process; });
__defineModule("console", (module) => { module.exports = console; });
__defineModule("util/types", (module) => { module.exports = __types; });
__defineModule("assert/strict", (module) => { module.exports = __nodeRequire("assert").strict; });
__defineModule("path/posix", (module) => { module.exports = __nodeRequire("path").posix; });
// node's `console.Console`: a console writing to the streams it is given
// (`process.stdout`'s writes are the run's console).
// (0035) Its counts and times node's `SafeMap`s.
Object.setPrototypeOf(__timers, __SafeMap.prototype);
Object.setPrototypeOf(__counts, __SafeMap.prototype);
console._times = __timers;
// (0034) node's accessors; (0035) the streams made when first asked for.
for (const k of ["_stdout", "_stderr"]) {
  let v, set = false;
  Object.defineProperty(console, k, { get() { return set ? v : __process[k.slice(1)]; }, set(x) { v = x; set = true; }, enumerable: false, configurable: true });
}
console.Console = function Console(stdout) {
  const stderr = arguments[1], ignoreErrors = arguments[2];
  if (!new.target) { return Reflect.construct(Console, [stdout, stderr, ignoreErrors]); }
  let options = stdout;
  if (options === null || typeof options !== "object" || typeof options.write === "function") { options = { stdout, stderr, ignoreErrors }; }
  const out = options.stdout;
  if (out === undefined || typeof out.write !== "function") { throw __nodeError(TypeError, "ERR_CONSOLE_WRITABLE_STREAM", "The \"stdout\" argument must be an instance of Writable. Received " + __argType(out)); }
  const err = options.stderr === undefined ? out : options.stderr;
  const counts = new __SafeMap(), times = new __SafeMap();
  let indent = "";
  const write = (s, stream) => { stream.write((indent === "" ? s : s.split("\n").map((l) => indent + l).join("\n")) + "\n"); };
  const fmt = (...xs) => (options.inspectOptions ? __formatWith({ ...__inspectDefaultOptions, ...options.inspectOptions }, ...xs) : __consoleFormat(...xs));
  const methods = {
    log: (...xs) => write(fmt(...xs), out), info: (...xs) => write(fmt(...xs), out), debug: (...xs) => write(fmt(...xs), out),
    warn: (...xs) => write(fmt(...xs), err), error: (...xs) => write(fmt(...xs), err),
    dir: (x, o) => write(__inspect(x, o && o.depth !== undefined ? o.depth : 2, { customInspect: false, ...o }), out),
    time: (label = "default") => { label = `${label}`; if (!times.has(label)) { times.set(label, performance.now()); } },
    timeEnd: (label = "default") => { label = `${label}`; if (times.has(label)) { write(label + ": " + __elapsed(performance.now() - times.get(label)), out); times.delete(label); } },
    timeLog: (label = "default", ...xs) => { label = `${label}`; if (times.has(label)) { write(fmt(label + ": " + __elapsed(performance.now() - times.get(label)), ...xs), out); } },
    trace: (...xs) => write("Trace: " + fmt(...xs), err),
    assert: (ok, ...xs) => { if (!ok) { write(xs.length === 0 ? "Assertion failed" : typeof xs[0] === "string" ? fmt("Assertion failed: " + xs[0], ...xs.slice(1)) : fmt("Assertion failed:", ...xs), err); } },
    clear: () => {},
    count: (label = "default") => { label = `${label}`; const n = (counts.get(label) || 0) + 1; counts.set(label, n); write(label + ": " + n, out); },
    countReset: (label = "default") => { counts.set(`${label}`, 0); },
    group: (...xs) => { if (xs.length > 0) { write(fmt(...xs), out); } indent += "  "; },
    groupEnd: () => { indent = indent.slice(2); },
    table: (x, props) => write(__table(x, props), out),
    dirxml: (...xs) => write(fmt(...xs), out),
    groupCollapsed: (...xs) => { if (xs.length > 0) { write(fmt(...xs), out); } indent += "  "; },
  };
  for (const [k, f] of Object.entries(methods)) { Object.defineProperty(f, "name", { value: k }); this[k] = f; }
  for (const [k, v] of [["_stdout", out], ["_stderr", err], ["_stdoutErrorHandler", undefined], ["_stderrErrorHandler", undefined], ["_ignoreErrors", options.ignoreErrors !== false], ["_times", times]]) {
    Object.defineProperty(this, k, { value: v, writable: true, enumerable: false, configurable: true });
  }
  // (0035) node's own symbols of a console, and its tag.
  for (const [k, v] of [["counts", counts], ["kColorMode", options.colorMode ?? "auto"], ["kIsConsole", true], ["kGroupIndentWidth", options.groupIndentation ?? 2], ["kGroupIndentationString", ""]]) {
    Object.defineProperty(this, __consoleSymbols[k], { value: v, writable: true, enumerable: false, configurable: true });
  }
  Object.defineProperty(this, Symbol.toStringTag, { value: "console", writable: false, enumerable: false, configurable: true });
};
// (0035) node's `Console.prototype`'s methods (a console's own are bound
// copies of them: these call a console's own), its `Symbol.hasInstance`.
function __consoleOwn(self, k, args) {
  const f = self !== null && typeof self === "object" && Object.hasOwn(self, k) ? self[k] : undefined;
  return Reflect.apply(typeof f === "function" ? f : console[k], self, args);
}
Object.assign(console.Console.prototype, {
  log(...args) { return __consoleOwn(this, "log", args); },
  info(...args) { return __consoleOwn(this, "info", args); },
  debug(...args) { return __consoleOwn(this, "debug", args); },
  warn(...args) { return __consoleOwn(this, "warn", args); },
  error(...args) { return __consoleOwn(this, "error", args); },
  dir(object, options) { return __consoleOwn(this, "dir", [object, options]); },
  time(label = "default") { return __consoleOwn(this, "time", [label]); },
  timeEnd(label = "default") { return __consoleOwn(this, "timeEnd", [label]); },
  timeLog(label = "default", ...data) { return __consoleOwn(this, "timeLog", [label, ...data]); },
  trace: function trace(...args) { return __consoleOwn(this, "trace", args); },
  assert(expression, ...args) { return __consoleOwn(this, "assert", [expression, ...args]); },
  clear() { return __consoleOwn(this, "clear", []); },
  count(label = "default") { return __consoleOwn(this, "count", [label]); },
  countReset(label = "default") { return __consoleOwn(this, "countReset", [label]); },
  group(...data) { return __consoleOwn(this, "group", data); },
  groupEnd() { return __consoleOwn(this, "groupEnd", []); },
  table(tabularData, properties) { return __consoleOwn(this, "table", [tabularData, properties]); },
});
console.Console.prototype.dirxml = console.Console.prototype.log;
console.Console.prototype.groupCollapsed = console.Console.prototype.group;
const __kIsConsole = Symbol("kIsConsole");
Object.defineProperty(console.Console, Symbol.hasInstance, { value: { value(instance) { return instance !== null && (typeof instance === "object" || typeof instance === "function") && (instance[__kIsConsole] === true || Object.prototype.isPrototypeOf.call(console.Console.prototype, instance)); } }.value, writable: false, enumerable: false, configurable: false });
// node's console's own symbols (its internals', none of them used here);
// (0035) the methods `Console.prototype`'s too.
// One set of these functions for `Console.prototype`, another for the
// global console (node's are two too).
const __consoleSymbolFns = () => [["kBindStreamsEager", { value(stdout, stderr) {} }.value], ["kBindStreamsLazy", { value(object) {} }.value], ["kBindProperties", { value(ignoreErrors, colorMode) {} }.value], ["kWriteToConsole", { value(streamSymbol, string) {} }.value], ["kGetInspectOptions", { value(stream) {} }.value], ["kFormatForStdout", { value(args) { return __consoleFormat(...args); } }.value], ["kFormatForStderr", { value(args) { return __consoleFormat(...args); } }.value]];
// (`Console.prototype`'s `function`s.)
const __consoleProtoFns = () => [["kBindStreamsEager", { value: function (stdout, stderr) {} }.value], ["kBindStreamsLazy", { value: function (object) {} }.value], ["kBindProperties", { value: function (ignoreErrors, colorMode) {} }.value], ["kWriteToConsole", { value: function (streamSymbol, string) {} }.value], ["kGetInspectOptions", { value: function (stream) {} }.value], ["kFormatForStdout", { value: function (args) { return __consoleFormat(...args); } }.value], ["kFormatForStderr", { value: function (args) { return __consoleFormat(...args); } }.value]];
const __consoleSymbols = { __proto__: null, kIsConsole: __kIsConsole };
for (const k of ["kBindStreamsEager", "kBindStreamsLazy", "kBindProperties", "kWriteToConsole", "kGetInspectOptions", "kFormatForStdout", "kFormatForStderr", "counts", "kColorMode", "kGroupIndentWidth", "kGroupIndentationString"]) { __consoleSymbols[k] = Symbol(k); }
for (const [k, v] of __consoleProtoFns()) { Object.defineProperty(console.Console.prototype, __consoleSymbols[k], { value: v, writable: true, enumerable: false, configurable: true }); }
for (const [k, v] of [...__consoleSymbolFns(), ["counts", __counts], ["kColorMode", "auto"], ["kIsConsole", true], ["kGroupIndentWidth", 2], ["kGroupIndentationString", ""]]) {
  Object.defineProperty(console, __consoleSymbols[k], { value: v, writable: true, enumerable: false, configurable: true });
}
{ const t = Object.getOwnPropertyDescriptor(console, Symbol.toStringTag); delete console[Symbol.toStringTag]; Object.defineProperty(console, Symbol.toStringTag, t); }
// (0033) node's globals made when first used (their modules loaded then):
// the web streams, messaging, `Headers` and `FormData`.
for (const [id, names] of [
  ["internal/webstreams/transformstream", ["TransformStream", "TransformStreamDefaultController"]],
  ["internal/webstreams/writablestream", ["WritableStream", "WritableStreamDefaultController", "WritableStreamDefaultWriter"]],
  ["internal/webstreams/readablestream", ["ReadableStream", "ReadableStreamDefaultReader", "ReadableStreamBYOBReader", "ReadableStreamBYOBRequest", "ReadableByteStreamController", "ReadableStreamDefaultController"]],
  ["internal/webstreams/queuingstrategies", ["ByteLengthQueuingStrategy", "CountQueuingStrategy"]],
  ["internal/webstreams/encoding", ["TextEncoderStream", "TextDecoderStream"]],
  ["internal/messaging", ["BroadcastChannel", "MessageChannel", "MessagePort", "MessageEvent"]],
  ["internal/deps/undici/undici", ["FormData", "Headers"]],
  ["internal/crypto/webcrypto", ["CryptoKey", "SubtleCrypto"]],
]) {
  for (const n of names) { __lazyGlobal(n, function () { const v = __nodeRequire(id)[n]; globalThis[n] = v; return v; }); }
}
// (0034) The engine's logged randomness, for node's crypto binding.
const __cryptoRandom = crypto.getRandomValues;
// (0035) node's `Crypto`, `crypto`'s prototype from the start: its members
// the engine's (node's own code takes their place once its webcrypto
// module is loaded, which fills this class).
const __cryptoUUID = crypto.randomUUID;
const __cryptoObject = crypto;
const __Crypto = class Crypto {
  constructor() { throw __nodeError(TypeError, "ERR_ILLEGAL_CONSTRUCTOR", "Illegal constructor"); }
  get subtle() { if (this !== __cryptoObject) { throw __nodeError(TypeError, "ERR_INVALID_THIS", 'Value of "this" must be of type Crypto'); } return __subtle(); }
};
Object.defineProperties(__Crypto.prototype, {
  subtle: { enumerable: true },
  getRandomValues: { value: function getRandomValues(array) { if (this !== __cryptoObject) { throw __nodeError(TypeError, "ERR_INVALID_THIS", 'Value of "this" must be of type Crypto'); } return Reflect.apply(__cryptoRandom, __cryptoObject, arguments); }, writable: true, enumerable: true, configurable: true },
  randomUUID: { value: function randomUUID() { if (this !== __cryptoObject) { throw __nodeError(TypeError, "ERR_INVALID_THIS", 'Value of "this" must be of type Crypto'); } return Reflect.apply(__cryptoUUID, __cryptoObject, arguments); }, writable: true, enumerable: true, configurable: true },
  [Symbol.toStringTag]: { value: "Crypto", writable: false, enumerable: false, configurable: true },
});
__nativeAll(__Crypto);
Object.setPrototypeOf(crypto, __Crypto.prototype);
__lazyGlobal("Crypto", function () { globalThis.Crypto = __Crypto; return __Crypto; });
// (0033) `crypto.subtle`: node's SubtleCrypto (its module loaded when first asked for).
function __subtle() { return __nodeRequire("internal/crypto/webcrypto").crypto.subtle; }
