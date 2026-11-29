// (0034) node's built-in functions' `length` (and `name`, where it is not the
// key's: an alias such as `Set.prototype.keys`, which is `values`): rows
// `owner|key=length[/name] …` of the objects `members.js` lists and of the
// global object's own functions (`globalThis`), a key `@@x` being `Symbol.x`
// and `get:x`/`set:x` an accessor's; `=length` is the function itself's.
// Run in node 22: `node lengths.js > lengths.txt`.
const src = require("fs").readFileSync(__dirname + "/members.js", "utf8");
const objs = new Function(src.slice(0, src.indexOf("const out = [];")) + "\nreturn objs;")();
objs.push(["globalThis", Object.fromEntries(Object.getOwnPropertyNames(globalThis).filter((k) => typeof Object.getOwnPropertyDescriptor(globalThis, k).value === "function").map((k) => [k, globalThis[k]]))]);
const out = [];
const keyOf = (k) => typeof k !== "symbol" ? k : Symbol.keyFor(k) !== undefined ? "@@for:" + Symbol.keyFor(k) : "@@" + k.description.replace(/^Symbol\./, "");
const shown = (k) => typeof k !== "symbol" ? k : `[${k.description}]`;
for (const [n, o] of objs) {
  const rows = [];
  if (typeof o === "function") rows.push(`=${o.length}`);
  for (const k of Reflect.ownKeys(o)) {
    const d = Object.getOwnPropertyDescriptor(o, k);
    const one = (f, key, want) => { if (typeof f !== "function") return; rows.push(`${key}=${f.length}${f.name !== want ? "/" + f.name : ""}`); };
    if ("value" in d) one(d.value, keyOf(k), shown(k));
    else { one(d.get, "get:" + keyOf(k), "get " + shown(k)); one(d.set, "set:" + keyOf(k), "set " + shown(k)); }
  }
  out.push(n + "|" + rows.join(" "));
}
console.log(out.join("\n"));
