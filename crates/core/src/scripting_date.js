// Date for scripts, on the logged clock (`now()`): a run replays to the same
// dates. Its time zone is UTC (local time is UTC), its locale formatting
// `Intl`'s (default `en-US`), as node with TZ=UTC writes them.
const __DAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const __MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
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
function __clip(t) {
  if (!Number.isFinite(t) || Math.abs(t) > 8.64e15) return NaN;
  return Math.trunc(t) + 0;
}
// MakeDay / MakeTime / MakeDate, as the spec has them.
function __makeDate(y, mo, d, h, mi, s, ms) {
  const args = [y, mo, d, h, mi, s, ms];
  if (args.some((v) => !Number.isFinite(v))) return NaN;
  const [Y, M, D, H, MI, S, MS] = args.map(Math.trunc);
  const ym = Y + Math.floor(M / 12);
  const mn = M - Math.floor(M / 12) * 12;
  const days = __daysFromCivil(ym, mn + 1, 1) + D - 1;
  return days * 86400000 + ((H * 60 + MI) * 60 + S) * 1000 + MS;
}
function __num(v, dflt) {
  return v === undefined ? dflt : Number(v);
}
function __year(y) {
  const n = Number(y);
  return Number.isFinite(n) && Math.trunc(n) >= 0 && Math.trunc(n) <= 99 ? 1900 + Math.trunc(n) : n;
}
function __parse(s) {
  s = String(s).trim();
  // ISO 8601 (date-only forms are UTC; local is UTC here too).
  let g = /^([+-]\d{6}|\d{4})(?:-(\d{2})(?:-(\d{2}))?)?(?:T(\d{2}):(\d{2})(?::(\d{2})(?:[.,](\d+))?)?)?(Z|[+-]\d{2}:?\d{2})?$/i.exec(s);
  if (g !== null) {
    if (g[1] === "-000000") return NaN;
    const n = (i, d) => (g[i] === null || g[i] === undefined ? d : Number(g[i]));
    const ms = g[7] === null || g[7] === undefined ? 0 : Number((g[7] + "00").slice(0, 3));
    if (n(2, 1) < 1 || n(2, 1) > 12 || n(3, 1) < 1 || n(3, 1) > 31 || n(4, 0) > 24 || n(5, 0) > 59 || n(6, 0) > 59) return NaN;
    if (n(4, 0) === 24 && (n(5, 0) !== 0 || n(6, 0) !== 0 || ms !== 0)) return NaN;
    let t = __makeDate(n(1, 0), n(2, 1) - 1, n(3, 1), n(4, 0), n(5, 0), n(6, 0), ms);
    const z = g[8];
    if (z !== null && z !== undefined && z.toUpperCase() !== "Z") {
      const sign = z.slice(0, 1) === "-" ? -1 : 1;
      const digits = z.slice(1).split(":").join("");
      t -= sign * (Number(digits.slice(0, 2)) * 60 + Number(digits.slice(2, 4))) * 60000;
    }
    return __clip(t);
  }
  // `Tue, 05 Mar 2024 10:20:30 GMT`, `Tue Mar 05 2024 10:20:30 GMT+0000 (…)`,
  // `March 5, 2024 10:20`, `5 Mar 2024`, `2024/03/05`, `03/05/2024`.
  let rest = s.replace(/\([^)]*\)/g, " ").replace(/,/g, " ").trim();
  let y = NaN, mo = NaN, d = NaN, h = 0, mi = 0, sec = 0, ms = 0, off = 0, pm = null;
  const words = rest.split(/\s+/).filter((w) => w !== "");
  for (const w of words) {
    let m;
    if ((m = /^(\d{1,4})\/(\d{1,2})\/(\d{1,4})$/.exec(w))) {
      if (m[1].length > 2) { y = Number(m[1]); mo = Number(m[2]) - 1; d = Number(m[3]); }
      else { mo = Number(m[1]) - 1; d = Number(m[2]); y = Number(m[3]); }
    } else if ((m = /^(\d{1,4})-(\d{1,2})-(\d{1,4})$/.exec(w))) {
      if (m[1].length > 2) { y = Number(m[1]); mo = Number(m[2]) - 1; d = Number(m[3]); }
      else { mo = Number(m[1]) - 1; d = Number(m[2]); y = Number(m[3]); }
    } else if ((m = /^(\d{1,2}):(\d{2})(?::(\d{2})(?:\.(\d+))?)?$/.exec(w))) {
      h = Number(m[1]); mi = Number(m[2]); sec = Number(m[3] || 0); ms = Number(((m[4] || "") + "000").slice(0, 3));
    } else if ((m = /^(?:GMT|UTC|Z)?([+-])(\d{2}):?(\d{2})$/i.exec(w))) {
      off = (m[1] === "-" ? -1 : 1) * (Number(m[2]) * 60 + Number(m[3]));
    } else if (/^(GMT|UTC|UT|Z)$/i.test(w)) {
      off = 0;
    } else if (/^(am|pm)$/i.test(w)) {
      pm = w.toLowerCase() === "pm";
    } else if (/^\d+$/.test(w)) {
      const v = Number(w);
      if (Number.isNaN(d) && w.length <= 2) d = v;
      else if (Number.isNaN(y)) y = v;
      else return NaN;
    } else {
      const k = w.slice(0, 3).toLowerCase();
      const mi2 = __MONTHS.findIndex((x) => x.toLowerCase() === k);
      if (mi2 >= 0) mo = mi2;
      else if (__DAYS.some((x) => x.toLowerCase() === k)) continue;
      else return NaN;
    }
  }
  if (Number.isNaN(y) || Number.isNaN(mo)) return NaN;
  if (Number.isNaN(d)) d = 1;
  if (y < 50 && String(y).length <= 2) y += 2000;
  else if (y < 100 && String(y).length <= 2) y += 1900;
  if (pm !== null) h = (h % 12) + (pm ? 12 : 0);
  return __clip(__makeDate(y, mo, d, h, mi, sec, ms) - off * 60000);
}
// A date's time value, kept where no listing sees it (`__hostView`).
function __tv(d) {
  const v = typeof d === "object" && d !== null ? __hostView(d) : undefined;
  if (typeof v !== "number") throw new TypeError("this is not a Date object.");
  return v;
}
function __dparts(t) {
  const days = Math.floor(t / 86400000);
  const rest = t - days * 86400000;
  const ymd = __civilFromDays(days);
  return [ymd[0], ymd[1], ymd[2], Math.floor(rest / 3600000), Math.floor(rest / 60000) % 60, Math.floor(rest / 1000) % 60, rest % 1000, (days + 4) - Math.floor((days + 4) / 7) * 7];
}
function __dget(d, i) { const t = __tv(d); return Number.isNaN(t) ? NaN : __dparts(t)[i]; }
// Set some of the parts (`undefined`: kept), as the setters do.
function __dset(d, changes) {
  const t = __tv(d);
  if (Number.isNaN(t) && changes[0] === undefined) return NaN;
  const p = Number.isNaN(t) ? [1970, 1, 1, 0, 0, 0, 0] : __dparts(t);
  const v = (i, dflt) => (changes[i] === undefined ? dflt : Number(changes[i]));
  const n = __clip(__makeDate(v(0, p[0]), v(1, p[1] - 1), v(2, p[2]), v(3, p[3]), v(4, p[4]), v(5, p[5]), v(6, p[6])));
  __hostView(d, n);
  return n;
}
function __year4(y) { return y < 0 ? "-" + __pad(-y, 6) : __pad(y, 4); }
var Date = class Date {
  // (0034) Seven parameters, as node's (its `length`).
  constructor(year, monthIndex, day, hours, minutes, seconds, ms) {
    const a = arguments;
    let t;
    if (a.length === 0) {
      t = __now();
    } else if (a.length === 1) {
      const v = a[0];
      if (v instanceof Date) t = v.getTime();
      else if (typeof v === "string") t = __parse(v);
      else if (typeof v === "object" && v !== null && typeof v[Symbol.toPrimitive] !== "function" && typeof v.valueOf === "function" && typeof v.valueOf() === "string") t = __parse(v.valueOf());
      else t = Number(v);
    } else {
      t = __makeDate(__year(a[0]), Number(a[1]), __num(a[2], 1), __num(a[3], 0), __num(a[4], 0), __num(a[5], 0), __num(a[6], 0));
    }
    __hostView(this, __clip(t));
  }
  static now() {
    return __now();
  }
  static parse(s) {
    return __parse(s);
  }
  static UTC(y, month, day, hours, minutes, seconds, ms) {
    return __clip(__makeDate(__year(y), __num(month, 0), __num(day, 1), __num(hours, 0), __num(minutes, 0), __num(seconds, 0), __num(ms, 0)));
  }
  toString() {
    if (Number.isNaN(__tv(this))) return "Invalid Date";
    return this.toDateString() + " " + this.toTimeString();
  }
  toDateString() {
    if (Number.isNaN(__tv(this))) return "Invalid Date";
    const p = __dparts(__tv(this));
    return __DAYS[p[7]] + " " + __MONTHS[p[1] - 1] + " " + __pad(p[2], 2) + " " + __year4(p[0]);
  }
  toTimeString() {
    if (Number.isNaN(__tv(this))) return "Invalid Date";
    const p = __dparts(__tv(this));
    return __pad(p[3], 2) + ":" + __pad(p[4], 2) + ":" + __pad(p[5], 2) + " GMT+0000 (Coordinated Universal Time)";
  }
  toISOString() {
    if (Number.isNaN(__tv(this))) throw new RangeError("Invalid time value");
    const p = __dparts(__tv(this));
    const y = p[0] >= 0 && p[0] <= 9999 ? __pad(p[0], 4) : (p[0] < 0 ? "-" : "+") + __pad(Math.abs(p[0]), 6);
    return y + "-" + __pad(p[1], 2) + "-" + __pad(p[2], 2) + "T" + __pad(p[3], 2) + ":" + __pad(p[4], 2) + ":" + __pad(p[5], 2) + "." + __pad(p[6], 3) + "Z";
  }
  toUTCString() {
    if (Number.isNaN(__tv(this))) return "Invalid Date";
    const p = __dparts(__tv(this));
    return __DAYS[p[7]] + ", " + __pad(p[2], 2) + " " + __MONTHS[p[1] - 1] + " " + __year4(p[0]) + " " + __pad(p[3], 2) + ":" + __pad(p[4], 2) + ":" + __pad(p[5], 2) + " GMT";
  }
  toGMTString() { return this.toUTCString(); }
  getDate() { return this.getUTCDate(); }
  setDate(d) { return this.setUTCDate(d); }
  getDay() { return this.getUTCDay(); }
  getFullYear() { return this.getUTCFullYear(); }
  setFullYear(y, m, d) { return this.setUTCFullYear(y, m, d); }
  getHours() { return this.getUTCHours(); }
  setHours(h, mi, s, ms) { return this.setUTCHours(h, mi, s, ms); }
  getMilliseconds() { return this.getUTCMilliseconds(); }
  setMilliseconds(ms) { return this.setUTCMilliseconds(ms); }
  getMinutes() { return this.getUTCMinutes(); }
  setMinutes(mi, s, ms) { return this.setUTCMinutes(mi, s, ms); }
  getMonth() { return this.getUTCMonth(); }
  setMonth(m, d) { return this.setUTCMonth(m, d); }
  getSeconds() { return this.getUTCSeconds(); }
  setSeconds(s, ms) { return this.setUTCSeconds(s, ms); }
  getTime() { return __tv(this); }
  setTime(t) { __tv(this); const n = __clip(Number(t)); __hostView(this, n); return n; }
  getTimezoneOffset() { return Number.isNaN(__tv(this)) ? NaN : 0; }
  getUTCDate() { return __dget(this, 2); }
  setUTCDate(d) { return __dset(this, [undefined, undefined, d]); }
  getUTCDay() { return __dget(this, 7); }
  getUTCFullYear() { return __dget(this, 0); }
  setUTCFullYear(y, m, d) { return __dset(this, [y, m, d]); }
  getUTCHours() { return __dget(this, 3); }
  setUTCHours(h, mi, s, ms) { return __dset(this, [undefined, undefined, undefined, h, mi, s, ms]); }
  getUTCMilliseconds() { return __dget(this, 6); }
  setUTCMilliseconds(ms) { return __dset(this, [undefined, undefined, undefined, undefined, undefined, undefined, ms]); }
  getUTCMinutes() { return __dget(this, 4); }
  setUTCMinutes(mi, s, ms) { return __dset(this, [undefined, undefined, undefined, undefined, mi, s, ms]); }
  getUTCMonth() { return __dget(this, 1) - 1; }
  setUTCMonth(m, d) { return __dset(this, [undefined, m, d]); }
  getUTCSeconds() { return __dget(this, 5); }
  setUTCSeconds(s, ms) { return __dset(this, [undefined, undefined, undefined, undefined, undefined, s, ms]); }
  valueOf() { return __tv(this); }
  getYear() { return this.getUTCFullYear() - 1900; }
  setYear(y) { return this.setUTCFullYear(__year(y)); }
  toJSON(key) { return Number.isNaN(__tv(this)) ? null : this.toISOString(); }
  toLocaleString(...a) { return __dateLocale(__tv(this), "any", a[0], a[1]); }
  toLocaleDateString(...a) { return __dateLocale(__tv(this), "date", a[0], a[1]); }
  toLocaleTimeString(...a) { return __dateLocale(__tv(this), "time", a[0], a[1]); }
  [Symbol.toPrimitive](hint) {
    if (hint === "number") return __tv(this);
    if (hint === "string" || hint === "default") return this.toString();
    throw new TypeError("Invalid hint: " + hint);
  }
};
// (0034) node's `toGMTString` is `toUTCString`.
Date.prototype.toGMTString = Date.prototype.toUTCString;
// `Date()` called (not `new`ed): the time now, as text.
__hostView(Date, function () { return new Date().toString(); });
