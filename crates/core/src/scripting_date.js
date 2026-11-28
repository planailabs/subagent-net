// Date for scripts, on the logged clock (`now()`): a run replays to the same
// dates. In UTC; parsing and formatting are ISO 8601.
function __daysFromCivil(y, m, d) {
  y -= m <= 2 ? 1 : 0;
  const era = Math.floor(y / 400);
  const yoe = y - era * 400;
  const doy = Math.floor((153 * (m + (m > 2 ? -3 : 9)) + 2) / 5) + d - 1;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146097 + doe - 719468;
}
function __civilFromDays(z) {
  z += 719468;
  const era = Math.floor(z / 146097);
  const doe = z - era * 146097;
  const yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146096)) / 365);
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const d = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const m = mp + (mp < 10 ? 3 : -9);
  return [yoe + era * 400 + (m <= 2 ? 1 : 0), m, d];
}
function __pad(n, w) {
  let s = String(Math.abs(n));
  while (s.length < w) s = "0" + s;
  return (n < 0 ? "-" : "") + s;
}
class Date {
  constructor(a, month, day, hours, minutes, seconds, ms) {
    if (a === undefined) {
      this.t = now();
    } else if (month !== undefined) {
      this.t = Date.UTC(a, month, day, hours, minutes, seconds, ms);
    } else if (typeof a === "string") {
      this.t = Date.parse(a);
    } else if (a instanceof Date) {
      this.t = a.t;
    } else {
      this.t = Number(a);
    }
  }
  static now() {
    return now();
  }
  static UTC(y, month, day, hours, minutes, seconds, ms) {
    const mo = month ?? 0;
    const y2 = y + Math.floor(mo / 12);
    const m = mo - Math.floor(mo / 12) * 12;
    const days = __daysFromCivil(y2, m + 1, 1) + (day ?? 1) - 1;
    return ((days * 24 + (hours ?? 0)) * 60 + (minutes ?? 0)) * 60000 + (seconds ?? 0) * 1000 + (ms ?? 0);
  }
  static parse(s) {
    const g = re.match("^(\\d{4})-(\\d{2})-(\\d{2})(?:[T ](\\d{2}):(\\d{2})(?::(\\d{2})(?:\\.(\\d{1,3})\\d*)?)?)?\\s*(Z|[+-]\\d{2}:?\\d{2})?$", String(s).trim());
    if (g === null) return NaN;
    const n = (i) => (g[i] === null || g[i] === undefined ? 0 : Number(g[i]));
    let ms = g[7] === null || g[7] === undefined ? 0 : Number((g[7] + "00").slice(0, 3));
    let t = Date.UTC(n(1), n(2) - 1, n(3), n(4), n(5), n(6), ms);
    const z = g[8];
    if (z !== null && z !== undefined && z !== "Z") {
      const sign = z.slice(0, 1) === "-" ? -1 : 1;
      const digits = z.slice(1).split(":").join("");
      t -= sign * (Number(digits.slice(0, 2)) * 60 + Number(digits.slice(2, 4))) * 60000;
    }
    return t;
  }
  getTime() { return this.t; }
  valueOf() { return this.t; }
  setTime(t) { this.t = Number(t); return this.t; }
  __parts() {
    const days = Math.floor(this.t / 86400000);
    const rest = this.t - days * 86400000;
    const ymd = __civilFromDays(days);
    return [ymd[0], ymd[1], ymd[2], Math.floor(rest / 3600000), Math.floor(rest / 60000) % 60, Math.floor(rest / 1000) % 60, rest % 1000, (days + 4) - Math.floor((days + 4) / 7) * 7];
  }
  getUTCFullYear() { return this.__parts()[0]; }
  getUTCMonth() { return this.__parts()[1] - 1; }
  getUTCDate() { return this.__parts()[2]; }
  getUTCHours() { return this.__parts()[3]; }
  getUTCMinutes() { return this.__parts()[4]; }
  getUTCSeconds() { return this.__parts()[5]; }
  getUTCMilliseconds() { return this.__parts()[6]; }
  getUTCDay() { return this.__parts()[7]; }
  getFullYear() { return this.getUTCFullYear(); }
  getMonth() { return this.getUTCMonth(); }
  getDate() { return this.getUTCDate(); }
  getHours() { return this.getUTCHours(); }
  getMinutes() { return this.getUTCMinutes(); }
  getSeconds() { return this.getUTCSeconds(); }
  getMilliseconds() { return this.getUTCMilliseconds(); }
  getDay() { return this.getUTCDay(); }
  getTimezoneOffset() { return 0; }
  toISOString() {
    const p = this.__parts();
    return __pad(p[0], 4) + "-" + __pad(p[1], 2) + "-" + __pad(p[2], 2) + "T" + __pad(p[3], 2) + ":" + __pad(p[4], 2) + ":" + __pad(p[5], 2) + "." + __pad(p[6], 3) + "Z";
  }
  toJSON() { return this.toISOString(); }
  // As JavaScript's: text, except where a number is asked for (`date - other`).
  [Symbol.toPrimitive](hint) { return hint === "number" ? this.t : this.toISOString(); }
  toString() { return this.toISOString(); }
}
