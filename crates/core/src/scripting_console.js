// console.table as node writes it (lib/internal/cli_table.js): the cells
// inspected as node's table inspects them (depth 0, an object of more than
// two keys as `[Object]`, at most three items of an array, on one line),
// left-aligned in columns as wide as their widest cell.
function __cellWidth(s) {
  let w = 0;
  for (const ch of s) {
    const c = ch.codePointAt(0);
    if ((c >= 0x300 && c <= 0x36f) || c === 0x200b || c === 0x200d || (c >= 0xfe00 && c <= 0xfe0f)) { continue; }
    const wide = (c >= 0x1100 && c <= 0x115f) || (c >= 0x2e80 && c <= 0xa4cf && c !== 0x303f) || (c >= 0xac00 && c <= 0xd7a3) || (c >= 0xf900 && c <= 0xfaff) || (c >= 0xfe30 && c <= 0xfe4f) || (c >= 0xff00 && c <= 0xff60) || (c >= 0xffe0 && c <= 0xffe6) || (c >= 0x1f300 && c <= 0x1f64f) || (c >= 0x1f900 && c <= 0x1f9ff) || (c >= 0x20000 && c <= 0x3fffd);
    w += wide ? 2 : 1;
  }
  return w;
}
function __tableCell(v) {
  if (v !== null && typeof v === "object" && !Array.isArray(v) && Object.keys(v).length > 2) {
    const p = Object.getPrototypeOf(v);
    return p === null ? "[Object: null prototype]" : "[" + (p.constructor && p.constructor.name ? p.constructor.name : "Object") + "]";
  }
  return __inspect(v, 0, { maxArrayLength: 3, breakLength: Infinity });
}
function __cliTable(head, columns) {
  const rows = [];
  const widths = head.map((h) => __cellWidth(h));
  const longest = Math.max(...columns.map((a) => a.length));
  for (let i = 0; i < head.length; i++) {
    const column = columns[i];
    for (let j = 0; j < longest; j++) {
      if (rows[j] === undefined) { rows[j] = []; }
      const value = rows[j][i] = Object.prototype.hasOwnProperty.call(column, j) ? column[j] : "";
      widths[i] = Math.max(widths[i] || 0, __cellWidth(value));
    }
  }
  const row = (r) => "│ " + r.map((c, i) => c + " ".repeat(widths[i] - __cellWidth(c))).join(" │ ") + " │";
  const divider = widths.map((w) => "─".repeat(w + 2));
  let out = "┌" + divider.join("┬") + "┐\n" + row(head) + "\n├" + divider.join("┼") + "┤\n";
  for (const r of rows) { out += row(r) + "\n"; }
  return out + "└" + divider.join("┴") + "┘";
}
function __table(data, properties) {
  if (properties !== undefined && !Array.isArray(properties)) { throw __nodeError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "properties" argument must be an instance of Array. Received ' + __argType(properties)); }
  if (data === null || typeof data !== "object") { return __format(data); }
  const index = (n) => Array.from({ length: n }, (_, i) => __tableCell(i));
  if (data instanceof Map) {
    const keys = [], values = [];
    for (const [k, v] of data) { keys.push(__tableCell(k)); values.push(__tableCell(v)); }
    return __cliTable(["(iteration index)", "Key", "Values"], [index(keys.length), keys, values]);
  }
  if (data instanceof Set) {
    const values = [];
    for (const v of data) { values.push(__tableCell(v)); }
    return __cliTable(["(iteration index)", "Values"], [index(values.length), values]);
  }
  const map = Object.create(null);
  let primitives = false;
  const valuesColumn = [];
  const indexKeys = Object.keys(data);
  for (let i = 0; i < indexKeys.length; i++) {
    const item = data[indexKeys[i]];
    const primitive = item === null || (typeof item !== "function" && typeof item !== "object");
    if (properties === undefined && primitive) {
      primitives = true;
      valuesColumn[i] = __tableCell(item);
    } else {
      for (const key of properties || Object.keys(item)) {
        if (map[key] === undefined) { map[key] = []; }
        map[key][i] = (primitive && properties) || !Object.prototype.hasOwnProperty.call(item, key) ? "" : __tableCell(item[key]);
      }
    }
  }
  const keys = Object.keys(map);
  const values = Object.values(map);
  if (primitives) { keys.push("Values"); values.push(valuesColumn); }
  keys.unshift("(index)");
  values.unshift(indexKeys);
  return __cliTable(keys, values);
}
