//! (0033) V8's sorts with a comparator, as resumable machines: each
//! comparison is a call of the loop (the comparator may call tools), made
//! in the order V8 makes it, with the arguments it gives (a comparator that
//! logs, or calls tools, sees what node's sees).
//!
//! `Array.prototype.sort`/`toSorted` is V8's TimSort
//! (`third_party/v8/builtins/array-sort.tq`: runs, binary insertion,
//! galloping merges); `%TypedArray%.prototype.sort`/`toSorted` V8's
//! top-down merge sort (`src/builtins/typed-array-sort.tq`). Each procedure
//! of theirs is a frame here, its locals its fields and `pc` where it goes
//! on: a comparison stops the machine with its pair, and the comparator's
//! result goes on with it.

use crate::value::Value;

/// V8's `kMinGallopWins`.
const MIN_GALLOP: usize = 7;

/// A sort under way.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Sorter {
    stack: Vec<Frame>,
    /// TimSort's temporary array (a merge's shorter run), or the typed
    /// merge sort's second work array.
    tmp: Vec<Value>,
    /// TimSort's pending runs (base, length).
    runs: Vec<(usize, usize)>,
    min_gallop: usize,
    /// What the last frame to end gave its caller.
    ret: isize,
    /// The comparator's last result (`NaN` as 0).
    order: f64,
    /// The typed arrays' merge sort (not TimSort).
    typed: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum Frame {
    /// `ArrayTimSortImpl`.
    Main { low: usize, remaining: usize, min_run: usize, cur: usize, pc: u8 },
    /// `CountAndMakeRun(lowArg, high)`.
    Count { low_arg: usize, high: usize, idx: usize, run_len: usize, desc: bool, prev: Value, pc: u8 },
    /// `BinaryInsertionSort(low, startArg, high)`.
    Insert { low: usize, start: usize, high: usize, left: usize, right: usize, mid: usize, pivot: Value, pc: u8 },
    /// `MergeCollapse`, `MergeForceCollapse`.
    Collapse { force: bool },
    /// `MergeAt(i)`.
    MergeAt { i: usize, base_a: usize, len_a: usize, base_b: usize, len_b: usize, pc: u8 },
    /// `GallopLeft`/`GallopRight(array, key, base, length, hint)` (the
    /// array the temporary one or the work array).
    Gallop { right: bool, on_tmp: bool, key: Value, base: isize, length: isize, hint: isize, last: isize, offset: isize, max: isize, m: isize, pc: u8 },
    /// `MergeLow`/`MergeHigh`.
    Merge { high: bool, base_a: isize, len_a: isize, base_b: isize, len_b: isize, dest: isize, ct: isize, cur: isize, mg: usize, wins_a: isize, wins_b: isize, first: bool, pc: u8 },
    /// `TypedArrayMergeSort(source, from, to, target)` (`source` the work
    /// array, or the temporary one), its `TypedArrayMerge` too.
    Typed { src_tmp: bool, from: usize, to: usize, middle: usize, left: usize, right: usize, t: usize, pc: u8 },
}

/// What a frame does next.
enum Act {
    Compare(Value, Value),
    Call(Frame),
    Return(isize),
}

fn min_run(mut n: usize) -> usize {
    let mut r = 0;
    while n >= 64 {
        r |= n & 1;
        n >>= 1;
    }
    n + r
}

/// `Copy(source, srcPos, target, dstPos, length)` within one array.
fn copy_within(a: &mut [Value], src: usize, dst: usize, n: usize) {
    if src < dst {
        for k in (0..n).rev() {
            a[dst + k] = a[src + k].clone();
        }
    } else {
        for k in 0..n {
            a[dst + k] = a[src + k].clone();
        }
    }
}

impl Sorter {
    /// A sort of `items` (TimSort's; `typed`: the typed arrays' merge sort).
    pub(crate) fn new(items: &[Value], typed: bool) -> Sorter {
        let mut s = Sorter { min_gallop: MIN_GALLOP, typed, ..Sorter::default() };
        let n = items.len();
        if n < 2 {
            return s;
        }
        if typed {
            // `work1` (the items, the result) and `work2` (a copy).
            s.tmp = items.to_vec();
            s.stack.push(Frame::Typed { src_tmp: true, from: 0, to: n, middle: 0, left: 0, right: 0, t: 0, pc: 0 });
        } else {
            s.stack.push(Frame::Main { low: 0, remaining: n, min_run: min_run(n), cur: 0, pc: 0 });
        }
        s
    }

    /// The comparator's result for the pair asked for last (if any), then:
    /// the next pair to compare (`comparefn(x, y)`), or `None` when `w` is
    /// sorted.
    pub(crate) fn next(&mut self, w: &mut [Value], result: Option<f64>) -> Option<(Value, Value)> {
        if let Some(r) = result {
            self.order = if r.is_nan() { 0.0 } else { r };
        }
        loop {
            let mut f = self.stack.pop()?;
            match self.exec(&mut f, w) {
                Act::Compare(x, y) => {
                    self.stack.push(f);
                    return Some((x, y));
                }
                Act::Call(g) => {
                    self.stack.push(f);
                    self.stack.push(g);
                }
                Act::Return(v) => self.ret = v,
            }
        }
    }

    /// The values the machine holds (for the memory audit).
    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        out.extend(self.tmp.iter().cloned());
        for f in &self.stack {
            match f {
                Frame::Count { prev, .. } => out.push(prev.clone()),
                Frame::Insert { pivot, .. } => out.push(pivot.clone()),
                Frame::Gallop { key, .. } => out.push(key.clone()),
                _ => {}
            }
        }
    }

    fn exec(&mut self, f: &mut Frame, w: &mut [Value]) -> Act {
        let lt = self.order < 0.0;
        match f {
            Frame::Main { low, remaining, min_run, cur, pc } => loop {
                match *pc {
                    0 => {
                        if *remaining == 0 {
                            *pc = 4;
                            continue;
                        }
                        *pc = 1;
                        return Act::Call(Frame::Count { low_arg: *low, high: *low + *remaining, idx: 0, run_len: 0, desc: false, prev: Value::Undefined, pc: 0 });
                    }
                    1 => {
                        *cur = self.ret as usize;
                        *pc = 2;
                        if *cur < *min_run {
                            let forced = (*min_run).min(*remaining);
                            let start = *low + *cur;
                            *cur = forced;
                            return Act::Call(Frame::Insert { low: *low, start, high: *low + forced, left: 0, right: 0, mid: 0, pivot: Value::Undefined, pc: 0 });
                        }
                    }
                    2 => {
                        self.runs.push((*low, *cur));
                        *pc = 3;
                        return Act::Call(Frame::Collapse { force: false });
                    }
                    3 => {
                        *low += *cur;
                        *remaining -= *cur;
                        *pc = 0;
                    }
                    4 => {
                        *pc = 5;
                        return Act::Call(Frame::Collapse { force: true });
                    }
                    _ => return Act::Return(0),
                }
            },
            Frame::Count { low_arg, high, idx, run_len, desc, prev, pc } => loop {
                let low = *low_arg + 1;
                match *pc {
                    0 => {
                        if low == *high {
                            return Act::Return(1);
                        }
                        *run_len = 2;
                        *pc = 1;
                        return Act::Compare(w[low].clone(), w[low - 1].clone());
                    }
                    1 => {
                        *desc = lt;
                        *prev = w[low].clone();
                        *idx = low + 1;
                        *pc = 2;
                    }
                    2 => {
                        if *idx >= *high {
                            *pc = 4;
                            continue;
                        }
                        *pc = 3;
                        return Act::Compare(w[*idx].clone(), prev.clone());
                    }
                    3 => {
                        let order = self.order;
                        if (*desc && order >= 0.0) || (!*desc && order < 0.0) {
                            *pc = 4;
                            continue;
                        }
                        *prev = w[*idx].clone();
                        *run_len += 1;
                        *idx += 1;
                        *pc = 2;
                    }
                    _ => {
                        if *desc {
                            w[*low_arg..*low_arg + *run_len].reverse();
                        }
                        return Act::Return(*run_len as isize);
                    }
                }
            },
            Frame::Insert { low, start, high, left, right, mid, pivot, pc } => loop {
                match *pc {
                    0 => {
                        if *low == *start {
                            *start += 1;
                        }
                        *pc = 1;
                    }
                    1 => {
                        if *start >= *high {
                            return Act::Return(0);
                        }
                        *left = *low;
                        *right = *start;
                        *pivot = w[*right].clone();
                        *pc = 2;
                    }
                    2 => {
                        if *left < *right {
                            *mid = *left + ((*right - *left) >> 1);
                            *pc = 3;
                            return Act::Compare(pivot.clone(), w[*mid].clone());
                        }
                        let mut p = *start;
                        while p > *left {
                            w[p] = w[p - 1].clone();
                            p -= 1;
                        }
                        w[*left] = pivot.clone();
                        *start += 1;
                        *pc = 1;
                    }
                    _ => {
                        if self.order < 0.0 {
                            *right = *mid;
                        } else {
                            *left = *mid + 1;
                        }
                        *pc = 2;
                    }
                }
            },
            Frame::Collapse { force } => {
                let runs = &self.runs;
                if runs.len() <= 1 {
                    return Act::Return(0);
                }
                let len = |i: usize| runs[i].1;
                let mut n = runs.len() - 2;
                let inv = |n: usize| n < 2 || len(n - 2) > len(n - 1) + len(n);
                if *force {
                    if n > 0 && len(n - 1) < len(n + 1) {
                        n -= 1;
                    }
                } else if !inv(n + 1) || !inv(n) {
                    if len(n - 1) < len(n + 1) {
                        n -= 1;
                    }
                } else if len(n) > len(n + 1) {
                    return Act::Return(0);
                }
                Act::Call(Frame::MergeAt { i: n, base_a: 0, len_a: 0, base_b: 0, len_b: 0, pc: 0 })
            }
            Frame::MergeAt { i, base_a, len_a, base_b, len_b, pc } => match *pc {
                0 => {
                    let size = self.runs.len();
                    (*base_a, *len_a) = self.runs[*i];
                    (*base_b, *len_b) = self.runs[*i + 1];
                    self.runs[*i].1 = *len_a + *len_b;
                    if *i + 3 == size {
                        self.runs[*i + 1] = self.runs[*i + 2];
                    }
                    self.runs.pop();
                    *pc = 1;
                    Act::Call(gallop(true, false, w[*base_b].clone(), *base_a as isize, *len_a as isize, 0))
                }
                1 => {
                    let k = self.ret as usize;
                    *base_a += k;
                    *len_a -= k;
                    if *len_a == 0 {
                        return Act::Return(0);
                    }
                    *pc = 2;
                    Act::Call(gallop(false, false, w[*base_a + *len_a - 1].clone(), *base_b as isize, *len_b as isize, *len_b as isize - 1))
                }
                2 => {
                    *len_b = self.ret as usize;
                    if *len_b == 0 {
                        return Act::Return(0);
                    }
                    *pc = 3;
                    let (a, la, b, lb) = (*base_a as isize, *len_a as isize, *base_b as isize, *len_b as isize);
                    Act::Call(Frame::Merge { high: la > lb, base_a: a, len_a: la, base_b: b, len_b: lb, dest: 0, ct: 0, cur: 0, mg: 0, wins_a: 0, wins_b: 0, first: false, pc: 0 })
                }
                _ => Act::Return(0),
            },
            Frame::Gallop { right, on_tmp, key, base, length, hint, last, offset, max, m, pc } => loop {
                let at = |k: isize, w: &[Value], tmp: &[Value]| -> Value { if *on_tmp { tmp[k as usize].clone() } else { w[k as usize].clone() } };
                let pair = |x: Value, key: &Value| if *right { (key.clone(), x) } else { (x, key.clone()) };
                // Whether the comparison says "further right" (GallopLeft:
                // `a[i] < key`; GallopRight: `key >= a[i]`).
                let g = (self.order < 0.0) != *right;
                match *pc {
                    0 => {
                        *last = 0;
                        *offset = 1;
                        *pc = 1;
                        let (x, y) = pair(at(*base + *hint, w, &self.tmp), key);
                        return Act::Compare(x, y);
                    }
                    1 => {
                        if g {
                            *max = *length - *hint;
                            *pc = 2;
                        } else {
                            *max = *hint + 1;
                            *pc = 4;
                        }
                    }
                    // Forwards from the hint.
                    2 => {
                        if *offset < *max {
                            *pc = 3;
                            let (x, y) = pair(at(*base + *hint + *offset, w, &self.tmp), key);
                            return Act::Compare(x, y);
                        }
                        *pc = 6;
                    }
                    3 => {
                        if !g {
                            *pc = 6;
                            continue;
                        }
                        *last = *offset;
                        *offset = (*offset << 1) + 1;
                        if *offset <= 0 {
                            *offset = *max;
                        }
                        *pc = 2;
                    }
                    6 => {
                        if *offset > *max {
                            *offset = *max;
                        }
                        *last += *hint;
                        *offset += *hint;
                        *pc = 8;
                    }
                    // Backwards from the hint.
                    4 => {
                        if *offset < *max {
                            *pc = 5;
                            let (x, y) = pair(at(*base + *hint - *offset, w, &self.tmp), key);
                            return Act::Compare(x, y);
                        }
                        *pc = 7;
                    }
                    5 => {
                        if g {
                            *pc = 7;
                            continue;
                        }
                        *last = *offset;
                        *offset = (*offset << 1) + 1;
                        if *offset <= 0 {
                            *offset = *max;
                        }
                        *pc = 4;
                    }
                    7 => {
                        if *offset > *max {
                            *offset = *max;
                        }
                        let t = *last;
                        *last = *hint - *offset;
                        *offset = *hint - t;
                        *pc = 8;
                    }
                    8 => {
                        *last += 1;
                        *pc = 9;
                    }
                    9 => {
                        if *last < *offset {
                            *m = *last + ((*offset - *last) >> 1);
                            *pc = 10;
                            let (x, y) = pair(at(*base + *m, w, &self.tmp), key);
                            return Act::Compare(x, y);
                        }
                        return Act::Return(*offset);
                    }
                    _ => {
                        if g {
                            *last = *m + 1;
                        } else {
                            *offset = *m;
                        }
                        *pc = 9;
                    }
                }
            },
            Frame::Merge { high, base_a, len_a, base_b, len_b, dest, ct, cur, mg, wins_a, wins_b, first, pc } => {
                const SUCCEED: u8 = 20;
                const COPY: u8 = 21;
                loop {
                    let tmp = &mut self.tmp;
                    if !*high {
                        // `MergeLow`: A in the temporary array, merged from the left.
                        match *pc {
                            0 => {
                                *tmp = w[*base_a as usize..(*base_a + *len_a) as usize].to_vec();
                                *dest = *base_a;
                                *ct = 0;
                                *cur = *base_b;
                                w[*dest as usize] = w[*cur as usize].clone();
                                *dest += 1;
                                *cur += 1;
                                *len_b -= 1;
                                if *len_b == 0 {
                                    *pc = SUCCEED;
                                    continue;
                                }
                                if *len_a == 1 {
                                    *pc = COPY;
                                    continue;
                                }
                                *mg = self.min_gallop;
                                *pc = 1;
                            }
                            1 => {
                                *wins_a = 0;
                                *wins_b = 0;
                                *pc = 2;
                            }
                            2 => {
                                *pc = 3;
                                return Act::Compare(w[*cur as usize].clone(), tmp[*ct as usize].clone());
                            }
                            3 => {
                                if self.order < 0.0 {
                                    w[*dest as usize] = w[*cur as usize].clone();
                                    *dest += 1;
                                    *cur += 1;
                                    *wins_b += 1;
                                    *len_b -= 1;
                                    *wins_a = 0;
                                    if *len_b == 0 {
                                        *pc = SUCCEED;
                                        continue;
                                    }
                                    *pc = if *wins_b as usize >= *mg { 4 } else { 2 };
                                } else {
                                    w[*dest as usize] = tmp[*ct as usize].clone();
                                    *dest += 1;
                                    *ct += 1;
                                    *wins_a += 1;
                                    *len_a -= 1;
                                    *wins_b = 0;
                                    if *len_a == 1 {
                                        *pc = COPY;
                                        continue;
                                    }
                                    *pc = if *wins_a as usize >= *mg { 4 } else { 2 };
                                }
                            }
                            4 => {
                                *mg += 1;
                                *first = true;
                                *pc = 5;
                            }
                            5 => {
                                if *wins_a as usize >= MIN_GALLOP || *wins_b as usize >= MIN_GALLOP || *first {
                                    *first = false;
                                    *mg = (*mg - 1).max(1);
                                    self.min_gallop = *mg;
                                    *pc = 6;
                                    return Act::Call(gallop(true, true, w[*cur as usize].clone(), *ct, *len_a, 0));
                                }
                                *mg += 1;
                                self.min_gallop = *mg;
                                *pc = 1;
                            }
                            6 => {
                                *wins_a = self.ret;
                                if *wins_a > 0 {
                                    for k in 0..*wins_a {
                                        w[(*dest + k) as usize] = tmp[(*ct + k) as usize].clone();
                                    }
                                    *dest += *wins_a;
                                    *ct += *wins_a;
                                    *len_a -= *wins_a;
                                    if *len_a == 1 {
                                        *pc = COPY;
                                        continue;
                                    }
                                    if *len_a == 0 {
                                        *pc = SUCCEED;
                                        continue;
                                    }
                                }
                                w[*dest as usize] = w[*cur as usize].clone();
                                *dest += 1;
                                *cur += 1;
                                *len_b -= 1;
                                if *len_b == 0 {
                                    *pc = SUCCEED;
                                    continue;
                                }
                                *pc = 7;
                                return Act::Call(gallop(false, false, tmp[*ct as usize].clone(), *cur, *len_b, 0));
                            }
                            7 => {
                                *wins_b = self.ret;
                                if *wins_b > 0 {
                                    copy_within(w, *cur as usize, *dest as usize, *wins_b as usize);
                                    *dest += *wins_b;
                                    *cur += *wins_b;
                                    *len_b -= *wins_b;
                                    if *len_b == 0 {
                                        *pc = SUCCEED;
                                        continue;
                                    }
                                }
                                w[*dest as usize] = tmp[*ct as usize].clone();
                                *dest += 1;
                                *ct += 1;
                                *len_a -= 1;
                                if *len_a == 1 {
                                    *pc = COPY;
                                    continue;
                                }
                                *pc = 5;
                            }
                            SUCCEED => {
                                for k in 0..(*len_a).max(0) {
                                    w[(*dest + k) as usize] = tmp[(*ct + k) as usize].clone();
                                }
                                return Act::Return(0);
                            }
                            _ => {
                                copy_within(w, *cur as usize, *dest as usize, *len_b as usize);
                                w[(*dest + *len_b) as usize] = tmp[*ct as usize].clone();
                                return Act::Return(0);
                            }
                        }
                    } else {
                        // `MergeHigh`: B in the temporary array, merged from the right.
                        match *pc {
                            0 => {
                                *tmp = w[*base_b as usize..(*base_b + *len_b) as usize].to_vec();
                                *dest = *base_b + *len_b - 1;
                                *ct = *len_b - 1;
                                *cur = *base_a + *len_a - 1;
                                w[*dest as usize] = w[*cur as usize].clone();
                                *dest -= 1;
                                *cur -= 1;
                                *len_a -= 1;
                                if *len_a == 0 {
                                    *pc = SUCCEED;
                                    continue;
                                }
                                if *len_b == 1 {
                                    *pc = COPY;
                                    continue;
                                }
                                *mg = self.min_gallop;
                                *pc = 1;
                            }
                            1 => {
                                *wins_a = 0;
                                *wins_b = 0;
                                *pc = 2;
                            }
                            2 => {
                                *pc = 3;
                                return Act::Compare(tmp[*ct as usize].clone(), w[*cur as usize].clone());
                            }
                            3 => {
                                if self.order < 0.0 {
                                    w[*dest as usize] = w[*cur as usize].clone();
                                    *dest -= 1;
                                    *cur -= 1;
                                    *wins_a += 1;
                                    *len_a -= 1;
                                    *wins_b = 0;
                                    if *len_a == 0 {
                                        *pc = SUCCEED;
                                        continue;
                                    }
                                    *pc = if *wins_a as usize >= *mg { 4 } else { 2 };
                                } else {
                                    w[*dest as usize] = tmp[*ct as usize].clone();
                                    *dest -= 1;
                                    *ct -= 1;
                                    *wins_b += 1;
                                    *len_b -= 1;
                                    *wins_a = 0;
                                    if *len_b == 1 {
                                        *pc = COPY;
                                        continue;
                                    }
                                    *pc = if *wins_b as usize >= *mg { 4 } else { 2 };
                                }
                            }
                            4 => {
                                *mg += 1;
                                *first = true;
                                *pc = 5;
                            }
                            5 => {
                                if *wins_a as usize >= MIN_GALLOP || *wins_b as usize >= MIN_GALLOP || *first {
                                    *first = false;
                                    *mg = (*mg - 1).max(1);
                                    self.min_gallop = *mg;
                                    *pc = 6;
                                    return Act::Call(gallop(true, false, tmp[*ct as usize].clone(), *base_a, *len_a, *len_a - 1));
                                }
                                *mg += 1;
                                self.min_gallop = *mg;
                                *pc = 1;
                            }
                            6 => {
                                *wins_a = *len_a - self.ret;
                                if *wins_a > 0 {
                                    *dest -= *wins_a;
                                    *cur -= *wins_a;
                                    copy_within(w, (*cur + 1) as usize, (*dest + 1) as usize, *wins_a as usize);
                                    *len_a -= *wins_a;
                                    if *len_a == 0 {
                                        *pc = SUCCEED;
                                        continue;
                                    }
                                }
                                w[*dest as usize] = tmp[*ct as usize].clone();
                                *dest -= 1;
                                *ct -= 1;
                                *len_b -= 1;
                                if *len_b == 1 {
                                    *pc = COPY;
                                    continue;
                                }
                                *pc = 7;
                                return Act::Call(gallop(false, true, w[*cur as usize].clone(), 0, *len_b, *len_b - 1));
                            }
                            7 => {
                                *wins_b = *len_b - self.ret;
                                if *wins_b > 0 {
                                    *dest -= *wins_b;
                                    *ct -= *wins_b;
                                    for k in 0..*wins_b {
                                        w[(*dest + 1 + k) as usize] = tmp[(*ct + 1 + k) as usize].clone();
                                    }
                                    *len_b -= *wins_b;
                                    if *len_b == 1 {
                                        *pc = COPY;
                                        continue;
                                    }
                                    if *len_b == 0 {
                                        *pc = SUCCEED;
                                        continue;
                                    }
                                }
                                w[*dest as usize] = w[*cur as usize].clone();
                                *dest -= 1;
                                *cur -= 1;
                                *len_a -= 1;
                                if *len_a == 0 {
                                    *pc = SUCCEED;
                                    continue;
                                }
                                *pc = 5;
                            }
                            SUCCEED => {
                                if *len_b > 0 {
                                    for k in 0..*len_b {
                                        w[(*dest - (*len_b - 1) + k) as usize] = tmp[k as usize].clone();
                                    }
                                }
                                return Act::Return(0);
                            }
                            _ => {
                                *dest -= *len_a;
                                *cur -= *len_a;
                                copy_within(w, (*cur + 1) as usize, (*dest + 1) as usize, *len_a as usize);
                                w[*dest as usize] = tmp[*ct as usize].clone();
                                return Act::Return(0);
                            }
                        }
                    }
                }
            }
            Frame::Typed { src_tmp, from, to, middle, left, right, t, pc } => loop {
                match *pc {
                    0 => {
                        *middle = *from + ((*to - *from) >> 1);
                        *pc = 1;
                        if *middle - *from > 1 {
                            return Act::Call(Frame::Typed { src_tmp: !*src_tmp, from: *from, to: *middle, middle: 0, left: 0, right: 0, t: 0, pc: 0 });
                        }
                    }
                    1 => {
                        *pc = 2;
                        if *to - *middle > 1 {
                            return Act::Call(Frame::Typed { src_tmp: !*src_tmp, from: *middle, to: *to, middle: 0, left: 0, right: 0, t: 0, pc: 0 });
                        }
                    }
                    2 => {
                        *left = *from;
                        *right = *middle;
                        *t = *from;
                        *pc = 3;
                    }
                    3 => {
                        if *t >= *to {
                            return Act::Return(0);
                        }
                        let src = |k: usize, w: &[Value], tmp: &[Value]| if *src_tmp { tmp[k].clone() } else { w[k].clone() };
                        if *left < *middle && *right >= *to {
                            let v = src(*left, w, &self.tmp);
                            *left += 1;
                            put(w, &mut self.tmp, *src_tmp, *t, v);
                            *t += 1;
                        } else if *left < *middle {
                            *pc = 4;
                            return Act::Compare(src(*left, w, &self.tmp), src(*right, w, &self.tmp));
                        } else {
                            let v = src(*right, w, &self.tmp);
                            *right += 1;
                            put(w, &mut self.tmp, *src_tmp, *t, v);
                            *t += 1;
                        }
                    }
                    _ => {
                        let src = |k: usize, w: &[Value], tmp: &[Value]| if *src_tmp { tmp[k].clone() } else { w[k].clone() };
                        let v = if self.order <= 0.0 {
                            *left += 1;
                            src(*left - 1, w, &self.tmp)
                        } else {
                            *right += 1;
                            src(*right - 1, w, &self.tmp)
                        };
                        put(w, &mut self.tmp, *src_tmp, *t, v);
                        *t += 1;
                        *pc = 3;
                    }
                }
            },
        }
    }
}

/// The typed merge sort's write into the target (the array that is not
/// the source).
fn put(w: &mut [Value], tmp: &mut [Value], src_tmp: bool, k: usize, v: Value) {
    if src_tmp {
        w[k] = v;
    } else {
        tmp[k] = v;
    }
}

fn gallop(right: bool, on_tmp: bool, key: Value, base: isize, length: isize, hint: isize) -> Frame {
    Frame::Gallop { right, on_tmp, key, base, length, hint, last: 0, offset: 1, max: 0, m: 0, pc: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sort(xs: &[i64], typed: bool) -> (Vec<i64>, usize) {
        let mut w: Vec<Value> = xs.iter().map(|x| Value::Int(*x)).collect();
        let mut s = Sorter::new(&w, typed);
        let mut r = None;
        let mut n = 0;
        while let Some((a, b)) = s.next(&mut w, r) {
            n += 1;
            r = Some((a.to_number() - b.to_number()).signum());
        }
        (w.iter().map(|v| v.to_number() as i64).collect(), n)
    }

    #[test]
    fn sorts_as_a_sort_does() {
        let mut seed = 12345u64;
        for len in [0usize, 1, 2, 3, 10, 31, 64, 65, 200, 1000, 3000] {
            let xs: Vec<i64> = (0..len)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    ((seed >> 33) % 100) as i64
                })
                .collect();
            let mut want = xs.clone();
            want.sort();
            assert_eq!(sort(&xs, false).0, want, "{len}");
            assert_eq!(sort(&xs, true).0, want, "{len}");
        }
    }
}
