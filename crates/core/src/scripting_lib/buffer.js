// The scripts' node:buffer (the prelude's own JavaScript, not node's), made when first required.
  const constants = { MAX_LENGTH: __kMaxLength, MAX_STRING_LENGTH: __kStringMaxLength };
  Object.defineProperties(constants, { MAX_LENGTH: { enumerable: true, writable: false, configurable: false }, MAX_STRING_LENGTH: { enumerable: true, writable: false, configurable: false } });
  module.exports = {
    // (0035) node 22's, not deprecated at run time.
    Buffer, SlowBuffer: __SlowBuffer,
    transcode: function transcode(source, fromEnc, toEnc) { return Buffer.from(Buffer.from(source).toString(fromEnc), toEnc); },
    isUtf8: function isUtf8(input) { try { new TextDecoder("utf-8", { fatal: true }).decode(input); return true; } catch { return false; } },
    isAscii: function isAscii(input) { const b = input instanceof ArrayBuffer ? new Uint8Array(input) : new Uint8Array(input.buffer, input.byteOffset, input.byteLength); for (let i = 0; i < b.length; i++) { if (b[i] > 127) { return false; } } return true; },
    kMaxLength: __kMaxLength, kStringMaxLength: __kStringMaxLength, btoa, atob, constants,
    INSPECT_MAX_BYTES: undefined,
    Blob,
    // A script makes no object URLs (`URL.createObjectURL`): none resolves.
    resolveObjectURL: function resolveObjectURL(url) { url = `${url}`; return undefined; },
    File,
  };
  // (0035) node's accessor (its `get` and `set`).
  Object.defineProperty(module.exports, "INSPECT_MAX_BYTES", { get() { return __INSPECT_MAX_BYTES; }, set(val) { __nodeRequire("internal/validators").validateNumber(val, "INSPECT_MAX_BYTES", 0); __INSPECT_MAX_BYTES = val; }, enumerable: true, configurable: true });
