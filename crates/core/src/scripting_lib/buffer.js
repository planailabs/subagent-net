// The scripts' node:buffer (the prelude's own JavaScript, not node's), made when first required.
  const constants = { MAX_LENGTH: __kMaxLength, MAX_STRING_LENGTH: __kStringMaxLength };
  Object.defineProperties(constants, { MAX_LENGTH: { enumerable: true, writable: false, configurable: false }, MAX_STRING_LENGTH: { enumerable: true, writable: false, configurable: false } });
  module.exports = {
    Buffer, SlowBuffer: __internalUtil.deprecate(SlowBuffer, "SlowBuffer() is deprecated. Please use Buffer.allocUnsafeSlow()", "DEP0030"),
    transcode(source, fromEnc, toEnc) { return Buffer.from(Buffer.from(source).toString(fromEnc), toEnc); },
    isUtf8(input) { try { new TextDecoder("utf-8", { fatal: true }).decode(input); return true; } catch { return false; } },
    isAscii(input) { const b = input instanceof ArrayBuffer ? new Uint8Array(input) : new Uint8Array(input.buffer, input.byteOffset, input.byteLength); for (let i = 0; i < b.length; i++) { if (b[i] > 127) { return false; } } return true; },
    kMaxLength: __kMaxLength, kStringMaxLength: __kStringMaxLength, btoa, atob, constants,
    get INSPECT_MAX_BYTES() { return __INSPECT_MAX_BYTES; }, set INSPECT_MAX_BYTES(v) { __nodeRequire("internal/validators").validateNumber(v, "INSPECT_MAX_BYTES", 0); __INSPECT_MAX_BYTES = v; },
    Blob,
    // A script makes no object URLs (`URL.createObjectURL`): none resolves.
    resolveObjectURL(url) { url = `${url}`; return undefined; },
    File,
  };
