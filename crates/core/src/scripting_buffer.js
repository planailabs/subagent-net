
// node's `Buffer` (a `Uint8Array` subclass, `FastBuffer`'s prototype its
// methods'), as node 22 has it: the encodings utf8, hex, base64(url),
// latin1/binary, ascii and utf16le/ucs2, the reads and writes of every
// width, `<Buffer 68 69>` inspected. Each buffer has a memory of its own
// (node's small ones share an 8 KiB pool, whose offsets depend on what node
// itself allocated before).
const __kMaxLength = 9007199254740991, __kStringMaxLength = 536870888;
let __INSPECT_MAX_BYTES = 50;
// `Buffer` (a class, called without `new` too: `Buffer(…)`, deprecated) and
// `FastBuffer`, which makes its instances (`new Buffer(…)` with
// `__fastMaking` set: `Buffer.prototype` theirs).
let __fastMaking = false;
var Buffer = class Buffer extends Uint8Array {
  constructor(arg, encodingOrOffset, length) {
    if (__fastMaking) {
      __fastMaking = false;
      super(arg, encodingOrOffset, length);
      return;
    }
    return __bufferCall(arg, encodingOrOffset, length);
  }
};
const __FastBuffer = function FastBuffer(bufferOrLength, byteOffset, length) {
  __fastMaking = true;
  return new Buffer(bufferOrLength, byteOffset, length);
};
function __normEncoding(enc) {
  if (enc === undefined || enc === null || enc === "utf8" || enc === "utf-8") { return "utf8"; }
  switch (String(enc).toLowerCase()) {
    case "utf8": case "utf-8": return "utf8";
    case "ucs2": case "ucs-2": case "utf16le": case "utf-16le": return "utf16le";
    case "latin1": case "binary": return "latin1";
    case "base64": return "base64";
    case "base64url": return "base64url";
    case "hex": return "hex";
    case "ascii": return "ascii";
    case "": return "utf8";
    default: return undefined;
  }
}
function __encodingOf(enc) {
  const e = __normEncoding(enc);
  if (e === undefined) { throw __nodeError(TypeError, "ERR_UNKNOWN_ENCODING", "Unknown encoding: " + enc); }
  return e;
}
// Bytes of a string in an encoding (a `Uint8Array`), and a string of bytes
// `[start, end)`: the interpreter's (`__bytesOf`, `__textOf`).
function __encode(s, enc) { return __bytesOf(s, enc); }
function __decode(bytes, enc, start, end) { return __textOf(bytes, enc, start, end); }
function __byteLength(s, enc) {
  switch (enc) {
    case "utf8": return __bytesOf(s, "utf8").length;
    case "latin1": case "ascii": return s.length;
    case "utf16le": return s.length * 2;
    case "hex": return s.length >>> 1;
    case "base64": case "base64url": {
      let n = s.length;
      if (n > 0 && s.charCodeAt(n - 1) === 61) { n--; }
      if (n > 1 && s.charCodeAt(n - 1) === 61) { n--; }
      return (n * 3) >>> 2;
    }
  }
}
function __isUint8(v) { return v instanceof Uint8Array; }
function __isView(v) { return ArrayBuffer.isView(v); }
function __outOfRange(name, range, received) {
  let r;
  if (typeof received === "bigint") {
    r = String(received);
    if (received > 2n ** 32n || received < -(2n ** 32n)) { r = __separated(r); }
    r += "n";
  } else if (Number.isInteger(received) && Math.abs(received) > 2 ** 32) {
    r = __separated(String(received));
  } else {
    r = __inspect(received);
  }
  return __nodeError(RangeError, "ERR_OUT_OF_RANGE", `The value of "${name}" is out of range. It must be ${range}. Received ${r}`);
}
function __separated(s) {
  let res = "";
  let i = s.length;
  const start = s[0] === "-" ? 1 : 0;
  for (; i >= start + 4; i -= 3) { res = `_${s.slice(i - 3, i)}${res}`; }
  return `${s.slice(0, i)}${res}`;
}
function __boundsError(value, length, type) {
  if (Math.floor(value) !== value) {
    if (typeof value !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "' + (type || "offset") + '" argument must be of type number. Received ' + __argType(value)); }
    throw __outOfRange(type || "offset", "an integer", value);
  }
  if (length < 0) { throw __nodeError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", "Attempt to access memory outside buffer bounds"); }
  throw __outOfRange(type || "offset", `>= ${type ? 1 : 0} and <= ${length}`, value);
}
function __checkOffset(buf, offset, size) {
  if (typeof offset !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "offset" argument must be of type number. Received ' + __argType(offset)); }
  if (offset !== Math.floor(offset) || offset < 0 || offset + size > buf.length) { __boundsError(offset, buf.length - size); }
}
function __view(buf) { return new DataView(buf.buffer, buf.byteOffset, buf.byteLength); }
function __checkInt(value, min, max, buf, offset, byteLength) {
  if (value > max || value < min) {
    const n = typeof min === "bigint" ? "n" : "";
    let range;
    if (byteLength > 3) {
      if (min === 0 || min === 0n) { range = `>= 0${n} and < 2${n} ** ${(byteLength + 1) * 8}${n}`; }
      else { range = `>= -(2${n} ** ${(byteLength + 1) * 8 - 1}${n}) and < 2 ** ${(byteLength + 1) * 8 - 1}${n}`; }
    } else {
      range = `>= ${min}${n} and <= ${max}${n}`;
    }
    throw __outOfRange("value", range, value);
  }
  __checkOffset(buf, offset, byteLength + 1);
}
function __checkByteLength(byteLength) {
  if (typeof byteLength !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "byteLength" argument must be of type number. Received ' + __argType(byteLength)); }
  if (!Number.isInteger(byteLength) || byteLength < 1 || byteLength > 6) { throw __outOfRange("byteLength", Number.isInteger(byteLength) ? ">= 1 and <= 6" : "an integer", byteLength); }
}
function __readUInt(buf, offset, n, le) {
  __checkOffset(buf, offset, n);
  let v = 0;
  for (let i = 0; i < n; i++) { v += buf[offset + (le ? i : n - 1 - i)] * 2 ** (8 * i); }
  return v;
}
function __readInt(buf, offset, n, le) {
  const v = __readUInt(buf, offset, n, le);
  return v >= 2 ** (8 * n - 1) ? v - 2 ** (8 * n) : v;
}
function __writeInt(buf, value, offset, n, le, signed) {
  const bits = 8 * n;
  const min = signed ? -(2 ** (bits - 1)) : 0, max = signed ? 2 ** (bits - 1) - 1 : 2 ** bits - 1;
  value = +value;
  __checkInt(value, min, max, buf, offset, n - 1);
  let v = value < 0 ? value + 2 ** bits : value;
  v = Math.trunc(v);
  for (let i = 0; i < n; i++) {
    const b = Math.floor(v / 2 ** (8 * i)) % 256;
    buf[offset + (le ? i : n - 1 - i)] = b;
  }
  return offset + n;
}
function __toInteger(v, d) {
  const n = +v;
  return Number.isNaN(n) ? d : Math.trunc(n);
}
// node's pool (`Buffer.poolSize`, 8 KiB): what `allocUnsafe`, `from` and
// `concat` make under half of it is a slice of it, each 8-aligned. A fresh
// `node script.mjs` has used it for 8 bytes, then for the script's source
// (under 4 KiB): the pool starts so (`__scriptBytes`, the driver's).
let __poolSize = 0, __allocPool, __allocBuffer, __poolOffset = 0;
function __createPool() {
  __poolSize = Buffer.poolSize;
  __allocBuffer = new __FastBuffer(__poolSize);
  __allocPool = __allocBuffer.buffer;
  __poolOffset = 0;
}
function __alignPool() {
  if (__poolOffset & 0x7) { __poolOffset |= 0x7; __poolOffset++; }
}
function __pool() {
  if (__allocPool !== undefined) { return; }
  __createPool();
  __poolOffset = 8;
  const n = typeof __scriptBytes === "number" ? __scriptBytes : 0;
  if (n > 0 && n < 4096) { __poolOffset += n; __alignPool(); }
}
function __allocate(size) {
  if (size <= 0) { return new __FastBuffer(); }
  if (size < (Buffer.poolSize >>> 1)) {
    __pool();
    if (size > (__poolSize - __poolOffset)) { __createPool(); }
    const b = new __FastBuffer(__allocPool, __poolOffset, size);
    __poolOffset += size;
    __alignPool();
    return b;
  }
  return new __FastBuffer(size);
}
function __fromString(s, enc) {
  const e = typeof enc === "string" && enc.length > 0 ? __encodingOf(enc) : "utf8";
  const bytes = __encode(s, e);
  const n = bytes.length;
  if (n === 0 || s.length >= (Buffer.poolSize >>> 1) || n >= (Buffer.poolSize >>> 1)) { return new __FastBuffer(bytes.buffer, bytes.byteOffset, n); }
  __pool();
  if (n > (__poolSize - __poolOffset)) { __createPool(); }
  const b = new __FastBuffer(__allocPool, __poolOffset, n);
  Uint8Array.prototype.set.call(b, bytes);
  __poolOffset += n;
  __alignPool();
  return b;
}
function __fromArrayLike(a) {
  const n = a.length >>> 0;
  const out = __allocate(n);
  if (Array.isArray(a) || ArrayBuffer.isView(a)) { Uint8Array.prototype.set.call(out, a); return out; }
  for (let i = 0; i < n; i++) { out[i] = a[i]; }
  return out;
}
function __bufferCall(arg, encodingOrOffset, length) {
  __bufferDeprecation();
  if (typeof arg === "number") {
    if (typeof encodingOrOffset === "string") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "string" argument must be of type string. Received ' + __argType(arg)); }
    return Buffer.alloc(arg);
  }
  return Buffer.from(arg, encodingOrOffset, length);
}
__hostView(Buffer, function Buffer(arg, encodingOrOffset, length) { return __bufferCall(arg, encodingOrOffset, length); });
__native(Buffer, "function");
let __bufferWarned = false;
function __bufferDeprecation() {
  if (__bufferWarned) { return; }
  __bufferWarned = true;
  process.emitWarning("Buffer() is deprecated due to security and usability issues. Please use the Buffer.alloc(), Buffer.allocUnsafe(), or Buffer.from() methods instead.", "DeprecationWarning", "DEP0005");
}
// (node's frame of the function the size was given to, as its validator's
// throw shows it: `at Function.alloc (node:buffer:399:3)`.)
function __validateSize(size, frame) {
  if (typeof size !== "number") { throw __nodeFramed(__nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "size" argument must be of type number. Received ' + __argType(size)), frame ? [frame] : []); }
  if (!(size >= 0 && size <= __kMaxLength)) { throw __nodeFramed(__outOfRange("size", `>= 0 && <= ${__kMaxLength}`, size), frame ? [frame] : []); }
}
const __bufferStatics = {
  poolSize: 8192,
  from: function from(value, encodingOrOffset, length) {
    if (typeof value === "string") { return __fromString(value, encodingOrOffset); }
    if (typeof value === "object" && value !== null) {
      if (value instanceof ArrayBuffer || (typeof SharedArrayBuffer === "function" && value instanceof SharedArrayBuffer)) {
        const max = value.byteLength;
        let offset = encodingOrOffset === undefined ? 0 : +encodingOrOffset;
        if (Number.isNaN(offset)) { offset = 0; }
        if (offset > max) { throw __nodeError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", '"offset" is outside of buffer bounds'); }
        let len;
        if (length === undefined) { len = max - offset; } else {
          len = +length;
          if (Number.isNaN(len) || len < 0) { len = 0; }
          if (len > max - offset) { throw __nodeError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", '"length" is outside of buffer bounds'); }
        }
        return new __FastBuffer(value, offset, len);
      }
      const valueOf = value.valueOf && value.valueOf();
      if (valueOf != null && valueOf !== value && (typeof valueOf === "string" || typeof valueOf === "object")) { return Buffer.from(valueOf, encodingOrOffset, length); }
      if (__isView(value)) {
        if (value instanceof Uint8Array) { const out = __allocate(value.length); out.set(value); return out; }
        if (!(value instanceof DataView)) { return __fromArrayLike(value); }
      }
      if (value.length !== undefined || value instanceof ArrayBuffer) {
        if (typeof value.length !== "number") { return new __FastBuffer(); }
        return __fromArrayLike(value);
      }
      if (value.type === "Buffer" && Array.isArray(value.data)) { return __fromArrayLike(value.data); }
      if (typeof value[Symbol.toPrimitive] === "function") {
        const primitive = value[Symbol.toPrimitive]("string");
        if (typeof primitive === "string") { return __fromString(primitive, encodingOrOffset); }
      }
    }
    throw __nodeFramed(__nodeError(TypeError, "ERR_INVALID_ARG_TYPE", "The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object. Received " + __argType(value)), ["Function.from (node:buffer:328:9)"]);
  },
  copyBytesFrom: function copyBytesFrom(view, offset, length) {
    if (!__isView(view) || view instanceof DataView) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "view" argument must be an instance of TypedArray. Received ' + __argType(view)); }
    const n = view.length;
    const start = offset === undefined ? 0 : offset;
    const end = length === undefined ? n : Math.min(n, start + length);
    if (start >= n || end <= start) { return new __FastBuffer(); }
    const bytes = new Uint8Array(view.buffer, view.byteOffset + start * view.BYTES_PER_ELEMENT, (end - start) * view.BYTES_PER_ELEMENT);
    const out = __allocate(bytes.length);
    out.set(bytes);
    return out;
  },
  of(...items) { const out = new __FastBuffer(items.length); for (let k = 0; k < items.length; k++) { out[k] = items[k]; } return out; },
  alloc: function alloc(size, fill, encoding) {
    __validateSize(size, "Function.alloc (node:buffer:399:3)");
    const out = new __FastBuffer(size);
    if (fill !== undefined && fill !== 0 && size > 0) { return out.fill(fill, encoding); }
    return out;
  },
  allocUnsafe: function allocUnsafe(size) { __validateSize(size, "Function.allocUnsafe (node:buffer:412:3)"); return __allocate(size); },
  allocUnsafeSlow: function allocUnsafeSlow(size) { __validateSize(size, "Function.allocUnsafeSlow (node:buffer:422:3)"); return new __FastBuffer(size); },
  isBuffer: function isBuffer(b) { return b instanceof Buffer; },
  compare: function compare(buf1, buf2) {
    if (!__isUint8(buf1)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "buf1" argument must be an instance of Buffer or Uint8Array. Received ' + __argType(buf1)); }
    if (!__isUint8(buf2)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "buf2" argument must be an instance of Buffer or Uint8Array. Received ' + __argType(buf2)); }
    return __compareBytes(buf1, 0, buf1.length, buf2, 0, buf2.length);
  },
  isEncoding: function isEncoding(encoding) { return typeof encoding === "string" && encoding.length !== 0 && __normEncoding(encoding) !== undefined; },
  concat: function concat(list, length) {
    if (!Array.isArray(list)) { throw __nodeFramed(__nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "list" argument must be an instance of Array. Received ' + __argType(list)), ["Function.concat (node:buffer:583:3)"]); }
    if (list.length === 0) { return new __FastBuffer(); }
    if (length === undefined) {
      length = 0;
      for (let i = 0; i < list.length; i++) {
        if (list[i].length) { length += list[i].length; }
      }
    } else if (typeof length !== "number") {
      throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "length" argument must be of type number. Received ' + __argType(length));
    }
    const out = Buffer.allocUnsafe(length);
    let pos = 0;
    for (let i = 0; i < list.length; i++) {
      const b = list[i];
      if (!__isUint8(b)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "list[${i}]" argument must be an instance of Buffer or Uint8Array. Received ` + __argType(b)); }
      const n = Math.min(b.length, length - pos);
      out.set(n === b.length ? b : b.subarray(0, n), pos);
      pos += n;
      if (pos >= length) { break; }
    }
    if (pos < length) { out.fill(0, pos, length); }
    return out;
  },
  byteLength: function byteLength(string, encoding) {
    if (typeof string !== "string") {
      if (__isView(string) || string instanceof ArrayBuffer) { return string.byteLength; }
      throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "string" argument must be of type string or an instance of Buffer or ArrayBuffer. Received ' + __argType(string));
    }
    return __byteLength(string, __normEncoding(encoding) || "utf8");
  },
};
Object.assign(Buffer, __bufferStatics);
// (0034) node's: a plain `get`, and its `isEncoding` under a symbol of its own.
Object.defineProperty(Buffer, Symbol.species, { get() { return __FastBuffer; }, enumerable: false, configurable: true });
Buffer[Symbol("kIsEncodingSymbol")] = Buffer.isEncoding;
function __nodeFramed(e, frames) { __nodeFrames(e, frames); return e; }
// Bytes compared and searched as Latin-1 strings (each byte one unit:
// their order is the bytes' order), by the interpreter's string methods.
function __compareBytes(a, as, ae, b, bs, be) {
  const x = __textOf(a, "latin1", as, ae), y = __textOf(b, "latin1", bs, be);
  return x < y ? -1 : x > y ? 1 : 0;
}
function __bytesIndexOf(buf, needle, from, last) {
  const hay = __textOf(buf, "latin1"), n = __textOf(needle, "latin1");
  return last ? hay.lastIndexOf(n, from) : hay.indexOf(n, from);
}
function __indexOf(buf, val, byteOffset, encoding, dir) {
  if (typeof byteOffset === "string") { encoding = byteOffset; byteOffset = undefined; }
  else if (byteOffset > 0x7fffffff) { byteOffset = 0x7fffffff; }
  else if (byteOffset < -0x80000000) { byteOffset = -0x80000000; }
  byteOffset = +byteOffset;
  if (Number.isNaN(byteOffset)) { byteOffset = dir ? 0 : buf.length; }
  byteOffset = Math.trunc(byteOffset);
  if (byteOffset < 0) { byteOffset += buf.length; }
  const last = !dir;
  if (typeof val === "number") {
    const v = String.fromCharCode(val >>> 0 & 255), hay = __textOf(buf, "latin1");
    if (last) { return byteOffset < 0 ? -1 : hay.lastIndexOf(v, byteOffset); }
    return hay.indexOf(v, Math.max(byteOffset, 0));
  }
  let needle;
  if (typeof val === "string") { needle = __encode(val, __encodingOf(encoding)); }
  else if (__isUint8(val)) { needle = val; }
  else { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "value" argument must be one of type number or string or an instance of Buffer or Uint8Array. Received ' + __argType(val)); }
  if (needle.length === 0) { return last ? Math.min(Math.max(byteOffset, 0), buf.length) : Math.min(Math.max(byteOffset, 0), buf.length); }
  if (!last && byteOffset < 0) { byteOffset = 0; }
  if (last && byteOffset < 0) { return -1; }
  return __bytesIndexOf(buf, needle, byteOffset, last);
}
function __fill(buf, value, offset, end, encoding) {
  if (typeof value === "string") {
    if (typeof offset === "string") { encoding = offset; offset = 0; end = buf.length; }
    else if (typeof end === "string") { encoding = end; end = buf.length; }
    const e = __encodingOf(encoding);
    if (value.length === 0) { value = 0; }
    else if (value.length === 1) {
      if (e === "utf8") { const code = value.charCodeAt(0); if (code < 128) { value = code; } }
      else if (e === "latin1") { value = value.charCodeAt(0); }
    }
    if (typeof value === "string") {
      const bytes = __encode(value, e);
      if (bytes.length === 0) { throw __nodeError(TypeError, "ERR_INVALID_ARG_VALUE", "The argument 'value' is invalid. Received " + __inspect(value)); }
      value = bytes;
    }
  }
  if (offset === undefined) { offset = 0; } else if (typeof offset !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "offset" argument must be of type number. Received ' + __argType(offset)); }
  if (end === undefined) { end = buf.length; } else if (typeof end !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "end" argument must be of type number. Received ' + __argType(end)); }
  if (offset < 0 || offset > buf.length) { throw __outOfRange("offset", `>= 0 and <= ${buf.length}`, offset); }
  if (end < 0 || end > buf.length) { throw __outOfRange("end", `>= 0 and <= ${buf.length}`, end); }
  if (end <= offset) { return buf; }
  if (typeof value === "number" || typeof value === "boolean") {
    Uint8Array.prototype.fill.call(buf, value & 255, offset, end);
  } else if (__isView(value)) {
    const bytes = value instanceof Uint8Array ? value : new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    if (bytes.length === 0) { throw __nodeError(TypeError, "ERR_INVALID_ARG_VALUE", "The argument 'value' is invalid. Received " + __inspect(value)); }
    // The pattern once, then copied over itself in doubling runs.
    const n = Math.min(bytes.length, end - offset);
    Uint8Array.prototype.set.call(buf, n === bytes.length ? bytes : bytes.subarray(0, n), offset);
    for (let done = n; done < end - offset; done *= 2) { Uint8Array.prototype.copyWithin.call(buf, offset + done, offset, offset + Math.min(done, end - offset - done)); }
  } else {
    Uint8Array.prototype.fill.call(buf, Number(value) & 255, offset, end);
  }
  return buf;
}
function __swap(buf, n) {
  if (buf.length % n !== 0) { throw __nodeError(RangeError, "ERR_INVALID_BUFFER_SIZE", `Buffer size must be a multiple of ${n * 8}-bits`); }
  for (let i = 0; i < buf.length; i += n) {
    for (let j = 0; j < n / 2; j++) { const t = buf[i + j]; buf[i + j] = buf[i + n - 1 - j]; buf[i + n - 1 - j] = t; }
  }
  return buf;
}
function __adjustOffset(offset, length) {
  offset = Math.trunc(offset);
  if (offset === 0 || Number.isNaN(offset)) { return 0; }
  if (offset < 0) { offset += length; return offset > 0 ? offset : 0; }
  if (offset < length) { return offset; }
  return length;
}
const __bufferProto = {};
for (const [name, n, signed] of [["UInt8", 1, false], ["UInt16", 2, false], ["UInt32", 4, false], ["Int8", 1, true], ["Int16", 2, true], ["Int32", 4, true]]) {
  for (const le of n === 1 ? [true] : [true, false]) {
    const suffix = n === 1 ? "" : le ? "LE" : "BE";
    __bufferProto["read" + name + suffix] = { [`read${name}${suffix}`]: function (offset = 0) { return signed ? __readInt(this, offset, n, le) : __readUInt(this, offset, n, le); } }[`read${name}${suffix}`];
    __bufferProto["write" + name + suffix] = { [`write${name}${suffix}`]: function (value, offset = 0) { return __writeInt(this, value, offset, n, le, signed); } }[`write${name}${suffix}`];
  }
}
Object.assign(__bufferProto, {
  readBigUInt64LE: function readBigUInt64LE(offset = 0) { __checkOffset(this, offset, 8); return __view(this).getBigUint64(offset, true); },
  readBigUInt64BE: function readBigUInt64BE(offset = 0) { __checkOffset(this, offset, 8); return __view(this).getBigUint64(offset, false); },
  readBigInt64LE: function readBigInt64LE(offset = 0) { __checkOffset(this, offset, 8); return __view(this).getBigInt64(offset, true); },
  readBigInt64BE: function readBigInt64BE(offset = 0) { __checkOffset(this, offset, 8); return __view(this).getBigInt64(offset, false); },
  writeBigUInt64LE: function writeBigUInt64LE(value, offset = 0) { return __writeBig(this, value, offset, true, false); },
  writeBigUInt64BE: function writeBigUInt64BE(value, offset = 0) { return __writeBig(this, value, offset, false, false); },
  writeBigInt64LE: function writeBigInt64LE(value, offset = 0) { return __writeBig(this, value, offset, true, true); },
  writeBigInt64BE: function writeBigInt64BE(value, offset = 0) { return __writeBig(this, value, offset, false, true); },
  readUIntLE: function readUIntLE(offset, byteLength) { __checkByteLength(byteLength); return __readUInt(this, offset, byteLength, true); },
  readUIntBE: function readUIntBE(offset, byteLength) { __checkByteLength(byteLength); return __readUInt(this, offset, byteLength, false); },
  readIntLE: function readIntLE(offset, byteLength) { __checkByteLength(byteLength); return __readInt(this, offset, byteLength, true); },
  readIntBE: function readIntBE(offset, byteLength) { __checkByteLength(byteLength); return __readInt(this, offset, byteLength, false); },
  writeUIntLE: function writeUIntLE(value, offset, byteLength) { __checkByteLength(byteLength); return __writeInt(this, value, offset, byteLength, true, false); },
  writeUIntBE: function writeUIntBE(value, offset, byteLength) { __checkByteLength(byteLength); return __writeInt(this, value, offset, byteLength, false, false); },
  writeIntLE: function writeIntLE(value, offset, byteLength) { __checkByteLength(byteLength); return __writeInt(this, value, offset, byteLength, true, true); },
  writeIntBE: function writeIntBE(value, offset, byteLength) { __checkByteLength(byteLength); return __writeInt(this, value, offset, byteLength, false, true); },
  readFloatLE: function readFloatLE(offset = 0) { __checkOffset(this, offset, 4); return __view(this).getFloat32(offset, true); },
  readFloatBE: function readFloatBE(offset = 0) { __checkOffset(this, offset, 4); return __view(this).getFloat32(offset, false); },
  readDoubleLE: function readDoubleLE(offset = 0) { __checkOffset(this, offset, 8); return __view(this).getFloat64(offset, true); },
  readDoubleBE: function readDoubleBE(offset = 0) { __checkOffset(this, offset, 8); return __view(this).getFloat64(offset, false); },
  writeFloatLE: function writeFloatLE(value, offset = 0) { value = +value; __checkOffset(this, offset, 4); __view(this).setFloat32(offset, value, true); return offset + 4; },
  writeFloatBE: function writeFloatBE(value, offset = 0) { value = +value; __checkOffset(this, offset, 4); __view(this).setFloat32(offset, value, false); return offset + 4; },
  writeDoubleLE: function writeDoubleLE(value, offset = 0) { value = +value; __checkOffset(this, offset, 8); __view(this).setFloat64(offset, value, true); return offset + 8; },
  writeDoubleBE: function writeDoubleBE(value, offset = 0) { value = +value; __checkOffset(this, offset, 8); __view(this).setFloat64(offset, value, false); return offset + 8; },
});
function __writeBig(buf, value, offset, le, signed) {
  if (typeof value !== "bigint") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "value" argument must be of type bigint. Received ' + __argType(value)); }
  const min = signed ? -(2n ** 63n) : 0n, max = signed ? 2n ** 63n - 1n : 2n ** 64n - 1n;
  __checkInt(value, min, max, buf, offset, 7);
  if (signed) { __view(buf).setBigInt64(offset, value, le); } else { __view(buf).setBigUint64(offset, value, le); }
  return offset + 8;
}
// node's lower-case aliases (`readUint8`, …), in its order.
const __bufferOrder = ["readBigUInt64LE", "readBigUInt64BE", "readBigUint64LE", "readBigUint64BE", "readBigInt64LE", "readBigInt64BE", "writeBigUInt64LE", "writeBigUInt64BE", "writeBigUint64LE", "writeBigUint64BE", "writeBigInt64LE", "writeBigInt64BE", "readUIntLE", "readUInt32LE", "readUInt16LE", "readUInt8", "readUIntBE", "readUInt32BE", "readUInt16BE", "readUintLE", "readUint32LE", "readUint16LE", "readUint8", "readUintBE", "readUint32BE", "readUint16BE", "readIntLE", "readInt32LE", "readInt16LE", "readInt8", "readIntBE", "readInt32BE", "readInt16BE", "writeUIntLE", "writeUInt32LE", "writeUInt16LE", "writeUInt8", "writeUIntBE", "writeUInt32BE", "writeUInt16BE", "writeUintLE", "writeUint32LE", "writeUint16LE", "writeUint8", "writeUintBE", "writeUint32BE", "writeUint16BE", "writeIntLE", "writeInt32LE", "writeInt16LE", "writeInt8", "writeIntBE", "writeInt32BE", "writeInt16BE", "readFloatLE", "readFloatBE", "readDoubleLE", "readDoubleBE", "writeFloatLE", "writeFloatBE", "writeDoubleLE", "writeDoubleBE"];
// (Assigned, as node assigns them: enumerable, in its order.)
const __bp = {};
for (const k of __bufferOrder) { __bp[k] = __bufferProto[k] || __bufferProto[k.replace("Uint", "UInt")]; }
for (const enc of ["ascii", "base64", "base64url", "latin1", "hex", "ucs2", "utf8"]) {
  const e = enc === "ucs2" ? "utf16le" : enc;
  __bp[enc + "Slice"] = { [enc + "Slice"](start = 0, end = this.length) { return __decode(this, e, start, end); } }[enc + "Slice"];
}
for (const enc of ["ascii", "base64", "base64url", "latin1", "hex", "ucs2", "utf8"]) {
  const e = enc === "ucs2" ? "utf16le" : enc;
  // (0035) node's own JavaScript (`function`s) for these, its C++'s for the others.
  __bp[enc + "Write"] = ["ascii", "latin1", "utf8"].includes(enc) ? { [enc + "Write"]: function (string, offset = 0, length = this.length - offset) { return __bufWrite(this, string, offset, length, e); } }[enc + "Write"] : { [enc + "Write"](string, offset = 0, length = this.length - offset) { return __bufWrite(this, string, offset, length, e); } }[enc + "Write"];
}
function __bufWrite(buf, string, offset, length, e) {
  if (offset < 0 || offset > buf.length) { throw __nodeError(RangeError, "ERR_BUFFER_OUT_OF_BOUNDS", '"offset" is outside of buffer bounds'); }
  let bytes = __encode(string, e);
  let n = Math.min(bytes.length, length, buf.length - offset);
  // A character that doesn't fit whole isn't written (utf8).
  if (e === "utf8" && n < bytes.length) { while (n > 0 && (bytes[n] & 0xc0) === 0x80) { n--; } }
  if (e === "utf16le") { n -= n % 2; }
  buf.set(bytes.subarray(0, n), offset);
  return n;
}
// (0034) node's names of the float methods (this machine's order: little-endian).
for (const [k, n] of [["readFloatLE", "readFloatForwards"], ["readFloatBE", "readFloatBackwards"], ["readDoubleLE", "readDoubleForwards"], ["readDoubleBE", "readDoubleBackwards"], ["writeFloatLE", "writeFloatForwards"], ["writeFloatBE", "writeFloatBackwards"], ["writeDoubleLE", "writeDoubleForwards"], ["writeDoubleBE", "writeDoubleBackwards"]]) {
  Object.defineProperty(__bp[k], "name", { value: n });
}
// (0034) node's lengths of these (its own `…Write`s take what they're given).
for (const k of ["base64Write", "base64urlWrite", "hexWrite", "ucs2Write"]) { Object.defineProperty(__bp[k], "length", { value: 0 }); }
Object.assign(Buffer.prototype, __bp);
Object.defineProperty(Buffer.prototype, "parent", { get() { if (!(this instanceof Buffer)) { return undefined; } return this.buffer; }, enumerable: true, configurable: true });
Object.defineProperty(Buffer.prototype, "offset", { get() { if (!(this instanceof Buffer)) { return undefined; } return this.byteOffset; }, enumerable: true, configurable: true });
const __bufferMethods = {
  copy: function copy(target, targetStart, sourceStart, sourceEnd) {
    if (!__isUint8(target)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "target" argument must be an instance of Buffer or Uint8Array. Received ' + __argType(target)); }
    targetStart = targetStart === undefined ? 0 : __toInteger(targetStart, 0);
    if (targetStart < 0) { throw __outOfRange("targetStart", ">= 0", targetStart); }
    sourceStart = sourceStart === undefined ? 0 : __toInteger(sourceStart, 0);
    if (sourceStart < 0 || sourceStart > this.length) { throw __outOfRange("sourceStart", `>= 0 and <= ${this.length}`, sourceStart); }
    sourceEnd = sourceEnd === undefined ? this.length : __toInteger(sourceEnd, 0);
    if (sourceEnd < 0) { throw __outOfRange("sourceEnd", ">= 0", sourceEnd); }
    if (targetStart >= target.length || sourceStart >= sourceEnd) { return 0; }
    sourceEnd = Math.min(sourceEnd, this.length);
    const n = Math.min(sourceEnd - sourceStart, target.length - targetStart);
    target.set(this.slice(sourceStart, sourceStart + n), targetStart);
    return n;
  },
  toString: function toString(encoding, start, end) {
    if (arguments.length === 0) { return __decode(this, "utf8", 0, this.length); }
    const len = this.length;
    if (start <= 0) { start = 0; } else if (start >= len) { return ""; } else { start = Math.trunc(start) || 0; }
    if (end === undefined || end > len) { end = len; } else { end = Math.trunc(end) || 0; }
    if (end <= start) { return ""; }
    if (encoding === undefined) { return __decode(this, "utf8", start, end); }
    return __decode(this, __encodingOf(encoding), start, end);
  },
  equals: function equals(otherBuffer) {
    if (!__isUint8(otherBuffer)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "otherBuffer" argument must be an instance of Buffer or Uint8Array. Received ' + __argType(otherBuffer)); }
    if (this === otherBuffer) { return true; }
    return this.byteLength === otherBuffer.byteLength && __compareBytes(this, 0, this.length, otherBuffer, 0, otherBuffer.length) === 0;
  },
  inspect: function inspect(recurseTimes, ctx) {
    const max = __INSPECT_MAX_BYTES;
    const actualMax = Math.min(max, this.length);
    const remaining = this.length - max;
    let str = this.hexSlice(0, actualMax).replace(/(.{2})/g, "$1 ").trim();
    if (remaining > 0) { str += ` ... ${remaining} more byte${remaining > 1 ? "s" : ""}`; }
    if (ctx) {
      let extras = false;
      const obj = { __proto__: null };
      for (const k of Object.keys(this)) {
        if (/^[0-9]+$/.test(k)) { continue; }
        extras = true;
        obj[k] = this[k];
      }
      if (extras) {
        if (this.length !== 0) { str += ", "; }
        str += __inspect(obj, ctx.depth === null ? null : ctx.depth, { ...ctx, breakLength: Infinity, compact: true }).slice(27, -2);
      }
    }
    return `<${this.constructor.name} ${str}>`;
  },
  compare: function compare(target, targetStart, targetEnd, sourceStart, sourceEnd) {
    if (!__isUint8(target)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "target" argument must be an instance of Buffer or Uint8Array. Received ' + __argType(target)); }
    if (arguments.length === 1) { return __compareBytes(this, 0, this.length, target, 0, target.length); }
    const ts = targetStart === undefined ? 0 : targetStart, te = targetEnd === undefined ? target.length : targetEnd;
    const ss = sourceStart === undefined ? 0 : sourceStart, se = sourceEnd === undefined ? this.length : sourceEnd;
    for (const [k, v, max] of [["targetStart", ts, target.length], ["targetEnd", te, target.length], ["sourceStart", ss, this.length], ["sourceEnd", se, this.length]]) {
      if (typeof v !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", `The "${k}" argument must be of type number. Received ` + __argType(v)); }
      if (v < 0 || v > max) { throw __outOfRange(k, `>= 0 and <= ${max}`, v); }
    }
    if (ss >= se) { return ts >= te ? 0 : -1; }
    if (ts >= te) { return 1; }
    return __compareBytes(this, ss, se, target, ts, te);
  },
  indexOf: function indexOf(val, byteOffset, encoding) { return __indexOf(this, val, byteOffset, encoding, true); },
  lastIndexOf: function lastIndexOf(val, byteOffset, encoding) { return __indexOf(this, val, byteOffset, encoding, false); },
  includes: function includes(val, byteOffset, encoding) { return this.indexOf(val, byteOffset, encoding) !== -1; },
  fill: function fill(value, offset, end, encoding) { return __fill(this, value, offset, end, encoding); },
  write: function write(string, offset, length, encoding) {
    if (typeof string !== "string") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "string" argument must be of type string. Received ' + __argType(string)); }
    if (offset === undefined) { return __bufWrite(this, string, 0, this.length, "utf8"); }
    if (length === undefined && typeof offset === "string") { return __bufWrite(this, string, 0, this.length, __encodingOf(offset)); }
    if (typeof offset !== "number") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "offset" argument must be of type number. Received ' + __argType(offset)); }
    if (offset < 0 || offset > this.length) { throw __outOfRange("offset", `>= 0 and <= ${this.length}`, offset); }
    const remaining = this.length - offset;
    if (length === undefined) { return __bufWrite(this, string, offset, remaining, "utf8"); }
    if (typeof length === "string") { return __bufWrite(this, string, offset, remaining, __encodingOf(length)); }
    if (length > remaining) { length = remaining; }
    return __bufWrite(this, string, offset, length, __encodingOf(encoding));
  },
  toJSON: function toJSON() {
    return { type: "Buffer", data: Array.from(this) };
  },
  subarray: function subarray(start, end) {
    const srcLength = this.length;
    start = __adjustOffset(start, srcLength);
    end = end !== undefined ? __adjustOffset(end, srcLength) : srcLength;
    const newLength = end > start ? end - start : 0;
    return new __FastBuffer(this.buffer, this.byteOffset + start, newLength);
  },
  slice: function slice(start, end) { return this.subarray(start, end); },
  swap16: function swap16() { return __swap(this, 2); },
  swap32: function swap32() { return __swap(this, 4); },
  swap64: function swap64() { return __swap(this, 8); },
};
__bufferMethods.toLocaleString = __bufferMethods.toString;
Object.assign(Buffer.prototype, __bufferMethods);
// (0035) Assigned, as node assigns it.
Object.defineProperty(Buffer.prototype, __custom, { value: Buffer.prototype.inspect, writable: true, enumerable: true, configurable: true });
const __SlowBuffer = function SlowBuffer(size) { __validateSize(size, "SlowBuffer (node:buffer:429:3)"); return Buffer.allocUnsafeSlow(size); };
Object.setPrototypeOf(__SlowBuffer.prototype, Uint8Array.prototype);
// (0035) As node's.
Object.setPrototypeOf(__SlowBuffer, Uint8Array);
// node's `Blob` and `File` (globals, and `buffer`'s): their bytes kept
// where no listing sees them, (0033) and their parts' lengths (`stream()`
// gives a part at a time, as node's).
// (0036) node's own symbols, in its order (`kHandle`, its bytes here;
// `kLength`; `kType`); the parts' lengths and a `File`'s name and time
// where no listing sees them.
const __kBlobBytes = Symbol("kHandle"), __kBlobLength = Symbol("kLength"), __kBlobType = Symbol("kType");
const __blobParts = new WeakMap(), __fileName = new WeakMap(), __fileModified = new WeakMap();
function __blobPart(p) {
  if (typeof p === "string") { return __encode(p, "utf8"); }
  if (p instanceof Blob) { return p[__kBlobBytes]; }
  if (p instanceof ArrayBuffer) { return new Uint8Array(p.slice(0)); }
  if (ArrayBuffer.isView(p)) { return Uint8Array.from(new Uint8Array(p.buffer, p.byteOffset, p.byteLength)); }
  return __encode(String(p), "utf8");
}
var Blob = class Blob {
  constructor(sources = [], options = undefined) {
    if (sources === null || typeof sources[Symbol.iterator] !== "function" || typeof sources === "string") { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "sources" argument must be a sequence. Received ' + __argType(sources)); }
    const parts = [], lengths = [];
    let n = 0;
    for (const p of sources) { const b = __blobPart(p); parts.push(b); n += b.length; if (p instanceof Blob) { lengths.push(...(__blobParts.get(p) ?? [b.length])); } else { lengths.push(b.length); } }
    const bytes = new Uint8Array(n);
    let at = 0;
    for (const b of parts) { bytes.set(b, at); at += b.length; }
    this[__kBlobBytes] = bytes;
    this[__kBlobLength] = n;
    __blobParts.set(this, lengths);
    const type = options?.type === undefined ? "" : String(options.type);
    this[__kBlobType] = /[^ -~]/.test(type) ? "" : type.toLowerCase();
  }
  // (0035) In node's order.
  get type() { return this[__kBlobType]; }
  get size() { return this[__kBlobBytes].length; }
  slice(start = 0, end = this.size, contentType = "") {
    const n = this.size;
    const rel = (v) => { v = Math.trunc(Number(v)) || 0; return v < 0 ? Math.max(n + v, 0) : Math.min(v, n); };
    const b = new Blob([], { type: contentType });
    const a = rel(start), z = rel(end);
    b[__kBlobBytes] = this[__kBlobBytes].slice(a, Math.max(a, z));
    b[__kBlobLength] = b[__kBlobBytes].length;
    // (0033) The parts it cuts.
    const lengths = [];
    let at = 0;
    for (const len of __blobParts.get(this) ?? [n]) { const from = Math.max(at, a), to = Math.min(at + len, Math.max(a, z)); if (to > from) { lengths.push(to - from); } at += len; }
    __blobParts.set(b, lengths);
    return b;
  }
  arrayBuffer() { return Promise.resolve(this[__kBlobBytes].slice().buffer); }
  text() { return Promise.resolve(new TextDecoder().decode(this[__kBlobBytes])); }
  bytes() { return Promise.resolve(this[__kBlobBytes].slice()); }
  // (0033) node's own (its reader's pull a part's bytes at a time).
  stream() {
    if (!(this instanceof Blob)) { throw new (__codes.ERR_INVALID_THIS)("Blob"); }
    const bytes = this[__kBlobBytes], lengths = (__blobParts.get(this) ?? [bytes.length]).slice();
    let at = 0;
    const reader = { pull(cb) { const n = lengths.shift(); if (n === undefined) { cb(0); return; } const part = bytes.slice(at, at + n); at += n; cb(1, part.buffer); } };
    return new ReadableStream({
      type: "bytes",
      start(c) { this.pendingPulls = []; },
      pull(c) {
        const { promise, resolve, reject } = Promise.withResolvers();
        this.pendingPulls.push({ resolve, reject });
        const readNext = () => {
          reader.pull((status, buffer) => {
            if (this.pendingPulls.length === 0) { return; }
            if (status === 0) {
              c.close();
              c.byobRequest?.respond(0);
              const pending = this.pendingPulls.shift();
              pending.resolve();
              return;
            }
            if (buffer !== undefined && buffer.byteLength !== 0) { c.enqueue(new Uint8Array(buffer)); }
            queueMicrotask(() => {
              if (c.desiredSize < 0) {
                if (this.pendingPulls.length !== 0) { const pending = this.pendingPulls.shift(); pending.resolve(); }
                return;
              }
              readNext();
            });
          });
        };
        readNext();
        return promise;
      },
      cancel(reason) { for (const pending of this.pendingPulls) { pending.reject(reason); } this.pendingPulls = []; },
    });
  }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (depth < 0) { return this; }
    const opts = { ...options, depth: options.depth == null ? null : options.depth - 1 };
    return `Blob ${inspect({ size: this.size, type: this.type }, opts)}`;
  }
  // (0035) node's: what a clone of it (a message's) carries.
  [__kClone]() {
    return { data: { handle: this[__kBlobBytes], type: this[__kBlobType], length: this[__kBlobLength], parts: __blobParts.get(this) }, deserializeInfo: "internal/blob:ClonedBlob" };
  }
  [__kDeserialize]({ handle, type, length, parts }) {
    this[__kBlobBytes] = handle;
    this[__kBlobType] = type;
    this[__kBlobLength] = length;
    __blobParts.set(this, parts);
  }
};
Object.defineProperty(Blob.prototype, Symbol.toStringTag, { value: "Blob", writable: false, enumerable: false, configurable: true });
var File = class File extends Blob {
  constructor(fileBits, fileName, options = {}) {
    if (arguments.length < 2) { throw __nodeError(TypeError, "ERR_MISSING_ARGS", 'The "fileBits" and "fileName" arguments must be specified'); }
    super(fileBits, options);
    __fileName.set(this, String(fileName));
    __fileModified.set(this, options?.lastModified === undefined ? Date.now() : Number(options.lastModified));
  }
  get name() { return __fileName.get(this); }
  get lastModified() { return __fileModified.get(this); }
  [__custom](depth, options) {
    const inspect = arguments[2];
    if (depth < 0) { return this; }
    const opts = { ...options, depth: options.depth == null ? null : options.depth - 1 };
    return `File ${inspect({ size: this.size, type: this.type, name: this.name, lastModified: this.lastModified }, opts)}`;
  }
};
Object.defineProperty(File.prototype, Symbol.toStringTag, { value: "File", writable: false, enumerable: false, configurable: true });
for (const C of [Blob, File]) {
  for (const k of Reflect.ownKeys(C.prototype)) { if (k !== "constructor" && typeof k === "string") { Object.defineProperty(C.prototype, k, { enumerable: true }); } }
}
