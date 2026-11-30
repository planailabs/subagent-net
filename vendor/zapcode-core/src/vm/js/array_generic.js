// (0028) Array.prototype's methods that change their object, as the
// specification has them, for an object that is no array of the VM's own
// (a proxy of one): every read, write, `in` and `delete` an operation on
// it, so a proxy's traps see each, in JavaScript's order. Each function is
// compiled alone (it names nothing global and makes no closures); `O` is
// the method's `this`, `a` its arguments, `E` the VM's helpers.
function push(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const n = a.length;
  if (len + n > 9007199254740991) throw new E.TypeError("Pushing " + n + " elements on an array-like of length " + len + " is disallowed, as the total surpasses 2**53-1");
  for (let i = 0; i < n; i++) {
    O["" + len] = a[i];
    len++;
  }
  O.length = len;
  return len;
}
function pop(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  if (len === 0) {
    O.length = 0;
    return undefined;
  }
  const k = "" + (len - 1);
  const v = O[k];
  delete O[k];
  O.length = len - 1;
  return v;
}
function shift(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  if (len === 0) {
    O.length = 0;
    return undefined;
  }
  const first = O["0"];
  for (let k = 1; k < len; k++) {
    const from = "" + k, to = "" + (k - 1);
    if (from in O) O[to] = O[from];
    else delete O[to];
  }
  delete O["" + (len - 1)];
  O.length = len - 1;
  return first;
}
function unshift(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const n = a.length;
  if (n > 0) {
    if (len + n > 9007199254740991) throw new E.TypeError("Invalid array length");
    for (let k = len; k > 0; k--) {
      const from = "" + (k - 1), to = "" + (k + n - 1);
      if (from in O) O[to] = O[from];
      else delete O[to];
    }
    for (let j = 0; j < n; j++) O["" + j] = a[j];
  }
  O.length = len + n;
  return len + n;
}
function splice(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  let rel = +a[0];
  rel = rel !== rel ? 0 : rel - (rel % 1);
  const start = rel < 0 ? (len + rel > 0 ? len + rel : 0) : rel < len ? rel : len;
  const items = a.length > 2 ? a.length - 2 : 0;
  let del;
  if (a.length === 0) del = 0;
  else if (a.length === 1) del = len - start;
  else {
    let dc = +a[1];
    dc = dc !== dc ? 0 : dc - (dc % 1);
    del = dc < 0 ? 0 : dc > len - start ? len - start : dc;
  }
  if (len + items - del > 9007199254740991) throw new E.TypeError("Invalid array length");
  let C = O.constructor;
  if (C !== null && (typeof C === "object" || typeof C === "function")) {
    C = C[E.species];
    if (C === null) C = undefined;
  }
  let A;
  if (C === undefined || C === E.Array) A = [];
  else if (typeof C !== "function") throw new E.TypeError("object.constructor[Symbol.species] is not a constructor");
  else A = new C(del);
  for (let k = 0; k < del; k++) {
    const from = "" + (start + k);
    if (from in O) A["" + k] = O[from];
  }
  A.length = del;
  if (items < del) {
    for (let k = start; k < len - del; k++) {
      const from = "" + (k + del), to = "" + (k + items);
      if (from in O) O[to] = O[from];
      else delete O[to];
    }
    for (let k = len; k > len - del + items; k--) delete O["" + (k - 1)];
  } else if (items > del) {
    for (let k = len - del; k > start; k--) {
      const from = "" + (k + del - 1), to = "" + (k + items - 1);
      if (from in O) O[to] = O[from];
      else delete O[to];
    }
  }
  for (let i = 0; i < items; i++) O["" + (start + i)] = a[i + 2];
  O.length = len - del + items;
  return A;
}
function reverse(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const middle = (len - (len % 2)) / 2;
  for (let lower = 0; lower !== middle; lower++) {
    const lk = "" + lower, uk = "" + (len - lower - 1);
    const lowerExists = lk in O;
    let lv, uv;
    if (lowerExists) lv = O[lk];
    const upperExists = uk in O;
    if (upperExists) uv = O[uk];
    if (lowerExists && upperExists) {
      O[lk] = uv;
      O[uk] = lv;
    } else if (upperExists) {
      O[lk] = uv;
      delete O[uk];
    } else if (lowerExists) {
      delete O[lk];
      O[uk] = lv;
    }
  }
  return O;
}
function fill(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  let s = +a[1];
  s = s !== s ? 0 : s - (s % 1);
  let k = s < 0 ? (len + s > 0 ? len + s : 0) : s < len ? s : len;
  let e = a[2] === undefined ? len : +a[2];
  e = e !== e ? 0 : e - (e % 1);
  const end = e < 0 ? (len + e > 0 ? len + e : 0) : e < len ? e : len;
  for (; k < end; k++) O["" + k] = a[0];
  return O;
}
function copyWithin(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  let t = +a[0];
  t = t !== t ? 0 : t - (t % 1);
  let to = t < 0 ? (len + t > 0 ? len + t : 0) : t < len ? t : len;
  let s = +a[1];
  s = s !== s ? 0 : s - (s % 1);
  let from = s < 0 ? (len + s > 0 ? len + s : 0) : s < len ? s : len;
  let e = a[2] === undefined ? len : +a[2];
  e = e !== e ? 0 : e - (e % 1);
  const fin = e < 0 ? (len + e > 0 ? len + e : 0) : e < len ? e : len;
  let count = fin - from < len - to ? fin - from : len - to;
  let dir = 1;
  if (from < to && to < from + count) {
    dir = -1;
    from = from + count - 1;
    to = to + count - 1;
  }
  for (; count > 0; count--) {
    const fk = "" + from, tk = "" + to;
    if (fk in O) O[tk] = O[fk];
    else delete O[tk];
    from += dir;
    to += dir;
  }
  return O;
}
function sort(O, a, E) {
  const cmp = a[0];
  if (cmp !== undefined && typeof cmp !== "function") throw new E.TypeError("The comparison function must be either a function or undefined");
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const items = [];
  for (let k = 0; k < len; k++) {
    const key = "" + k;
    if (key in O) items.push(O[key]);
  }
  items.sort(cmp);
  let j = 0;
  for (; j < items.length; j++) O["" + j] = items[j];
  for (; j < len; j++) delete O["" + j];
  return O;
}

function forEach(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].forEach(f);
  for (let k = 0; k < len; k++) {
    const key = "" + k;
    if (key in O) f.call(a[1], O[key], k, O);
  }
  return undefined;
}
function map(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].map(f);
  let C = O.constructor;
  if (C !== null && (typeof C === "object" || typeof C === "function")) {
    C = C[E.species];
    if (C === null) C = undefined;
  }
  let A;
  if (C === undefined || C === E.Array) {
    A = [];
    A.length = len;
  } else if (typeof C !== "function") throw new E.TypeError("object.constructor[Symbol.species] is not a constructor");
  else A = new C(len);
  for (let k = 0; k < len; k++) {
    const key = "" + k;
    if (key in O) A[key] = f.call(a[1], O[key], k, O);
  }
  return A;
}
function filter(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].filter(f);
  let C = O.constructor;
  if (C !== null && (typeof C === "object" || typeof C === "function")) {
    C = C[E.species];
    if (C === null) C = undefined;
  }
  let A;
  if (C === undefined || C === E.Array) A = [];
  else if (typeof C !== "function") throw new E.TypeError("object.constructor[Symbol.species] is not a constructor");
  else A = new C(0);
  let to = 0;
  for (let k = 0; k < len; k++) {
    const key = "" + k;
    if (key in O) {
      const v = O[key];
      if (f.call(a[1], v, k, O)) {
        A["" + to] = v;
        to++;
      }
    }
  }
  return A;
}
function some(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].some(f);
  for (let k = 0; k < len; k++) {
    const key = "" + k;
    if (key in O && f.call(a[1], O[key], k, O)) return true;
  }
  return false;
}
function every(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].every(f);
  for (let k = 0; k < len; k++) {
    const key = "" + k;
    if (key in O && !f.call(a[1], O[key], k, O)) return false;
  }
  return true;
}
function find(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].find(f);
  for (let k = 0; k < len; k++) {
    const v = O["" + k];
    if (f.call(a[1], v, k, O)) return v;
  }
  return undefined;
}
function findIndex(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].findIndex(f);
  for (let k = 0; k < len; k++) {
    if (f.call(a[1], O["" + k], k, O)) return k;
  }
  return -1;
}
function findLast(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].findLast(f);
  for (let k = len - 1; k >= 0; k--) {
    const v = O["" + k];
    if (f.call(a[1], v, k, O)) return v;
  }
  return undefined;
}
function findLastIndex(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].findLastIndex(f);
  for (let k = len - 1; k >= 0; k--) {
    if (f.call(a[1], O["" + k], k, O)) return k;
  }
  return -1;
}
function reduce(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].reduce(f);
  let k = 0, acc;
  if (a.length >= 2) acc = a[1];
  else {
    let found = false;
    for (; k < len && !found; k++) {
      const key = "" + k;
      if (key in O) {
        acc = O[key];
        found = true;
      }
    }
    if (!found) throw new E.TypeError("Reduce of empty array with no initial value");
  }
  for (; k < len; k++) {
    const key = "" + k;
    if (key in O) acc = f.call(undefined, acc, O[key], k, O);
  }
  return acc;
}
function reduceRight(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const f = a[0];
  if (typeof f !== "function") [].reduceRight(f);
  let k = len - 1, acc;
  if (a.length >= 2) acc = a[1];
  else {
    let found = false;
    for (; k >= 0 && !found; k--) {
      const key = "" + k;
      if (key in O) {
        acc = O[key];
        found = true;
      }
    }
    if (!found) throw new E.TypeError("Reduce of empty array with no initial value");
  }
  for (; k >= 0; k--) {
    const key = "" + k;
    if (key in O) acc = f.call(undefined, acc, O[key], k, O);
  }
  return acc;
}
function indexOf(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  if (len === 0) return -1;
  let n = +a[1];
  n = n !== n ? 0 : n - (n % 1);
  if (n === Infinity) return -1;
  let k = n >= 0 ? n : len + n > 0 ? len + n : 0;
  for (; k < len; k++) {
    const key = "" + k;
    if (key in O && O[key] === a[0]) return k;
  }
  return -1;
}
function lastIndexOf(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  if (len === 0) return -1;
  let n = a.length > 1 ? +a[1] : len - 1;
  n = n !== n ? 0 : n - (n % 1);
  if (n === -Infinity) return -1;
  let k = n >= 0 ? (n < len - 1 ? n : len - 1) : len + n;
  for (; k >= 0; k--) {
    const key = "" + k;
    if (key in O && O[key] === a[0]) return k;
  }
  return -1;
}
function includes(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  if (len === 0) return false;
  let n = +a[1];
  n = n !== n ? 0 : n - (n % 1);
  if (n === Infinity) return false;
  let k = n >= 0 ? n : len + n > 0 ? len + n : 0;
  const s = a[0];
  for (; k < len; k++) {
    const v = O["" + k];
    if (v === s || (v !== v && s !== s)) return true;
  }
  return false;
}
function at(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  let r = +a[0];
  r = r !== r ? 0 : r - (r % 1);
  const k = r >= 0 ? r : len + r;
  if (k < 0 || k >= len) return undefined;
  return O["" + k];
}
function join(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  const sep = a[0] === undefined ? "," : `${a[0]}`;
  let r = "";
  for (let k = 0; k < len; k++) {
    if (k > 0) r += sep;
    const v = O["" + k];
    r += v === undefined || v === null ? "" : `${v}`;
  }
  return r;
}

// Typed arrays' methods that make one of their kind, for an instance of a
// script's subclass (TypedArraySpeciesCreate: its own constructor runs), and
// the statics `from`/`of` of such a subclass (`O` is the class). `E.default`
// is the built-in constructor of the kind, `E.check(a, n)` checks what a
// constructor made (a typed array, of at least `n` elements).
function typedMap(O, a, E) {
  const len = O.length;
  const f = a[0];
  if (typeof f !== "function") new E.default(0).map(f);
  let C = O.constructor;
  if (C === undefined) C = E.default;
  else {
    if (C === null || (typeof C !== "object" && typeof C !== "function")) throw new E.TypeError("The .constructor property is not an object");
    const S = C[E.species];
    C = S === undefined || S === null ? E.default : S;
  }
  if (typeof C !== "function") throw new E.TypeError("object.constructor[Symbol.species] is not a constructor");
  const A = E.check(new C(len), len, "map");
  for (let k = 0; k < len; k++) A[k] = f.call(a[1], O[k], k, O);
  return A;
}
function typedFilter(O, a, E) {
  const len = O.length;
  const f = a[0];
  if (typeof f !== "function") new E.default(0).filter(f);
  const kept = [];
  for (let k = 0; k < len; k++) {
    const v = O[k];
    if (f.call(a[1], v, k, O)) kept.push(v);
  }
  let C = O.constructor;
  if (C === undefined) C = E.default;
  else {
    if (C === null || (typeof C !== "object" && typeof C !== "function")) throw new E.TypeError("The .constructor property is not an object");
    const S = C[E.species];
    C = S === undefined || S === null ? E.default : S;
  }
  if (typeof C !== "function") throw new E.TypeError("object.constructor[Symbol.species] is not a constructor");
  const n = kept.length;
  const A = E.check(new C(n), n, "filter");
  for (let k = 0; k < n; k++) A[k] = kept[k];
  return A;
}
function typedSlice(O, a, E) {
  const len = O.length;
  let s = +a[0];
  s = s !== s ? 0 : s - (s % 1);
  let k = s < 0 ? (len + s > 0 ? len + s : 0) : s < len ? s : len;
  let e = a[1] === undefined ? len : +a[1];
  e = e !== e ? 0 : e - (e % 1);
  const fin = e < 0 ? (len + e > 0 ? len + e : 0) : e < len ? e : len;
  const count = fin - k > 0 ? fin - k : 0;
  let C = O.constructor;
  if (C === undefined) C = E.default;
  else {
    if (C === null || (typeof C !== "object" && typeof C !== "function")) throw new E.TypeError("The .constructor property is not an object");
    const S = C[E.species];
    C = S === undefined || S === null ? E.default : S;
  }
  if (typeof C !== "function") throw new E.TypeError("object.constructor[Symbol.species] is not a constructor");
  const A = E.check(new C(count), count, "slice");
  for (let n = 0; k < fin; k++, n++) A[n] = O[k];
  return A;
}
function typedSubarray(O, a, E) {
  const len = O.length;
  let s = +a[0];
  s = s !== s ? 0 : s - (s % 1);
  const b = s < 0 ? (len + s > 0 ? len + s : 0) : s < len ? s : len;
  let e = a[1] === undefined ? len : +a[1];
  e = e !== e ? 0 : e - (e % 1);
  const fin = e < 0 ? (len + e > 0 ? len + e : 0) : e < len ? e : len;
  const n = fin - b > 0 ? fin - b : 0;
  const buffer = O.buffer, offset = O.byteOffset + b * O.BYTES_PER_ELEMENT;
  let C = O.constructor;
  if (C === undefined) C = E.default;
  else {
    if (C === null || (typeof C !== "object" && typeof C !== "function")) throw new E.TypeError("The .constructor property is not an object");
    const S = C[E.species];
    C = S === undefined || S === null ? E.default : S;
  }
  if (typeof C !== "function") throw new E.TypeError("object.constructor[Symbol.species] is not a constructor");
  return E.check(new C(buffer, offset, n), 0, "subarray");
}
function typedFrom(O, a, E) {
  const src = a[0], f = a[1];
  if (f !== undefined && typeof f !== "function") E.default.from([], f);
  const items = [];
  if (src === null || src === undefined) E.default.from(src);
  const it = src[E.iterator];
  if (it !== undefined && it !== null) {
    for (const v of src) items.push(v);
  } else {
    const o = src;
    let len = +o.length;
    len = len !== len || len <= 0 ? 0 : len - (len % 1);
    for (let k = 0; k < len; k++) items.push(o[k]);
  }
  const len = items.length;
  const A = E.check(new O(len), len, "from");
  for (let k = 0; k < len; k++) A[k] = f === undefined ? items[k] : f.call(a[2], items[k], k);
  return A;
}
function typedOf(O, a, E) {
  const len = a.length;
  const A = E.check(new O(len), len, "of");
  for (let k = 0; k < len; k++) A[k] = a[k];
  return A;
}
// (0034) Each element's `toLocaleString(locales, options)`, as ECMA-402 has it.
function toLocaleString(O, a, E) {
  let len = +O.length;
  len = len !== len || len <= 0 ? 0 : len >= 9007199254740991 ? 9007199254740991 : len - (len % 1);
  let R = "";
  for (let k = 0; k !== len; k++) {
    if (k !== 0) R += ",";
    const x = O["" + k];
    if (x !== undefined && x !== null) R += `${x.toLocaleString(a[0], a[1])}`;
  }
  return R;
}
// (0034) V8's `SortCompareDefault`: both converted to strings at each
// comparison (a sort's comparator when none is given and an item converts
// by code of its own), compared by UTF-16 units.
function sortCompareDefault(x, y) {
  const a = `${x}`;
  const b = `${y}`;
  if (a === b) return 0;
  return a < b ? -1 : 1;
}
