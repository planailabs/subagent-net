// node's own members of its built-ins, in its order, with their attributes:
// `name|key:flags` rows (flags: w e c, f a function, g/s an accessor's getter/setter).
const TA = Object.getPrototypeOf(Int8Array);
const globals = ["Object", "Function", "Array", "Number", "Boolean", "String", "Symbol", "BigInt", "JSON", "Reflect", "Promise", "Map", "Set", "WeakMap", "WeakSet", "WeakRef", "FinalizationRegistry", "RegExp", "Error", "TypeError", "RangeError", "SyntaxError", "ReferenceError", "EvalError", "URIError", "AggregateError", "ArrayBuffer", "SharedArrayBuffer", "DataView", "Int8Array", "Uint8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array", "Int32Array", "Uint32Array", "Float32Array", "Float64Array", "BigInt64Array", "BigUint64Array", "Iterator", "Proxy", "Atomics", "Intl", "URL", "URLSearchParams", "TextEncoder", "TextDecoder", "Math"];
const objs = [];
for (const g of globals) {
  const o = globalThis[g];
  objs.push([g, o]);
  if (typeof o === "function" && o.prototype) objs.push([g + ".prototype", o.prototype]);
}
objs.push(["TypedArray", TA], ["TypedArray.prototype", TA.prototype], ...["setTimeout", "setImmediate", "setInterval", "clearTimeout", "clearInterval", "clearImmediate", "queueMicrotask", "structuredClone", "atob", "btoa"].map((n) => [n, globalThis[n]]));
for (const k of ["NumberFormat", "DateTimeFormat", "PluralRules", "RelativeTimeFormat", "ListFormat", "Collator", "DisplayNames", "Segmenter", "Locale"]) {
  objs.push(["Intl." + k, Intl[k]], ["Intl." + k + ".prototype", Intl[k].prototype]);
}
const gen = function* () {}, agen = async function* () {};
objs.push(["Generator.prototype", Object.getPrototypeOf(gen()).__proto__], ["AsyncGenerator.prototype", Object.getPrototypeOf(agen()).__proto__]);
// (0032) %AsyncIteratorPrototype%, the generator and async functions' prototypes and constructors.
const GF = Object.getPrototypeOf(gen), AGF = Object.getPrototypeOf(agen), AF = Object.getPrototypeOf(async function () {});
objs.push(["AsyncIterator.prototype", Object.getPrototypeOf(Object.getPrototypeOf(agen.prototype))], ["GeneratorFunction", GF.constructor], ["GeneratorFunction.prototype", GF], ["AsyncGeneratorFunction", AGF.constructor], ["AsyncGeneratorFunction.prototype", AGF], ["AsyncFunction", AF.constructor], ["AsyncFunction.prototype", AF]);
objs.push(["Array Iterator.prototype", Object.getPrototypeOf([][Symbol.iterator]())], ["Map Iterator.prototype", Object.getPrototypeOf(new Map()[Symbol.iterator]())], ["Set Iterator.prototype", Object.getPrototypeOf(new Set()[Symbol.iterator]())], ["String Iterator.prototype", Object.getPrototypeOf(""[Symbol.iterator]())], ["RegExp String Iterator.prototype", Object.getPrototypeOf(/a/[Symbol.matchAll](""))], ["Segmenter String Iterator.prototype", Object.getPrototypeOf(new Intl.Segmenter().segment("")[Symbol.iterator]())], ["Iterator Helper.prototype", Object.getPrototypeOf([].values().map((x) => x))], ["Iterator Wrap.prototype", Object.getPrototypeOf(Iterator.from({ next() {} }))], ["Segments.prototype", Object.getPrototypeOf(new Intl.Segmenter().segment(""))]);
// (0036) node's timers' prototypes.
{ const t = setTimeout(() => {}, 0), i = setImmediate(() => {}); objs.push(["Timeout.prototype", Object.getPrototypeOf(t)], ["Immediate.prototype", Object.getPrototypeOf(i)]); clearTimeout(t); clearImmediate(i); }
// (0035) The built-ins' static functions node writes with `function` (a `prototype` of their own).
objs.push(["URL.createObjectURL", URL.createObjectURL], ["URL.revokeObjectURL", URL.revokeObjectURL], ["Error.ErrorPrepareStackTrace", Error.prepareStackTrace]);
const out = [];
for (const [n, o] of objs) {
  const rows = [];
  for (const k of Reflect.ownKeys(o)) {
    const d = Object.getOwnPropertyDescriptor(o, k);
    let f = (d.writable ? "w" : "") + (d.enumerable ? "e" : "") + (d.configurable ? "c" : "");
    if ("value" in d) { if (typeof d.value === "function") f += "f"; }
    else { if (d.get) f += "g"; if (d.set) f += "s"; }
    const key = typeof k !== "symbol" ? k : Symbol.keyFor(k) !== undefined ? "@@for:" + Symbol.keyFor(k) : "@@" + k.description.replace(/^Symbol\./, "");
    rows.push(key + ":" + f);
  }
  out.push(n + "|" + rows.join(" "));
}
console.log(out.join("\n"));
