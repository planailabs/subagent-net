// The scripts' node:string_decoder (the prelude's own JavaScript, not node's), made when first required.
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
