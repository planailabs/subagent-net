// The scripts' node:perf_hooks (the prelude's own JavaScript, not node's), made when first required.
  const { validateObject, validateInteger, validateNumber } = __nodeRequire("internal/validators");
  const { codes: { ERR_INVALID_ARG_TYPE, ERR_OUT_OF_RANGE } } = __internalErrors;
  // node's histograms (`createHistogram`'s, `monitorEventLoopDelay`'s): the
  // values recorded, their percentiles exact.
  const kValues = Symbol("kValues"), kExceeds = Symbol("kExceeds"), kLast = Symbol("kLast");
  class Histogram {
    constructor() { this[kValues] = []; this[kExceeds] = 0; }
    get count() { return this[kValues].length; }
    get countBigInt() { return BigInt(this.count); }
    get min() { return this.count === 0 ? 9223372036854776000 : Math.min(...this[kValues]); }
    get minBigInt() { return this.count === 0 ? 9223372036854775807n : BigInt(this.min); }
    get max() { return this.count === 0 ? 0 : Math.max(...this[kValues]); }
    get maxBigInt() { return BigInt(this.max); }
    get mean() { return this.count === 0 ? NaN : this[kValues].reduce((a, b) => a + b, 0) / this.count; }
    get stddev() { if (this.count === 0) { return NaN; } const m = this.mean; return Math.sqrt(this[kValues].reduce((a, b) => a + (b - m) ** 2, 0) / this.count); }
    get exceeds() { return this[kExceeds]; }
    get exceedsBigInt() { return BigInt(this[kExceeds]); }
    percentile(percentile) {
      validateNumber(percentile, "percentile");
      if (!(percentile > 0 && percentile <= 100)) { throw new ERR_OUT_OF_RANGE("percentile", "> 0 && <= 100", percentile); }
      if (this.count === 0) { return 0; }
      const v = this[kValues].slice().sort((a, b) => a - b);
      return v[Math.min(v.length - 1, Math.max(0, Math.ceil((percentile / 100) * v.length) - 1))];
    }
    percentileBigInt(percentile) { return BigInt(this.percentile(percentile)); }
    // As HdrHistogram's percentile iteration: 0, 50, 75, 87.5, … until
    // the highest value, then 100.
    get percentiles() {
      const m = new Map();
      if (this.count === 0) { m.set(100, 0); return m; }
      const v = this[kValues].slice().sort((a, b) => a - b);
      const max = v[v.length - 1];
      for (let k = 0; ; k++) {
        const p = k === 0 ? 0 : 100 - 100 / 2 ** k;
        const val = v[Math.max(1, Math.ceil((p / 100) * v.length)) - 1];
        m.set(p, val);
        if (val === max || k > 64) { m.set(100, max); break; }
      }
      return m;
    }
    get percentilesBigInt() { const m = new Map(); for (const [k, v] of this.percentiles) { m.set(k, BigInt(v)); } return m; }
    reset() { this[kValues] = []; this[kExceeds] = 0; }
    toJSON() { return { count: this.count, min: this.min, max: this.max, mean: this.mean, exceeds: this.exceeds, stddev: this.stddev, percentiles: Object.fromEntries(this.percentiles) }; }
  }
  class RecordableHistogram extends Histogram {
    record(val) {
      if (typeof val === "bigint") { val = Number(val); }
      validateInteger(val, "val", 1);
      this[kValues].push(val);
    }
    recordDelta() { const now = performance.now(); if (this[kLast] !== undefined) { this[kValues].push(Math.max(1, Math.round((now - this[kLast]) * 1e6))); } this[kLast] = now; }
    add(other) { for (const v of other[kValues]) { this[kValues].push(v); } this[kExceeds] += other[kExceeds]; }
  }
  class IntervalHistogram extends Histogram {
    // The loop's delays are never measured here (no other work runs).
    enable() { return false; }
    disable() { return false; }
  }
  function createHistogram(options = {}) {
    validateObject(options, "options");
    return new RecordableHistogram();
  }
  function monitorEventLoopDelay(options = {}) {
    validateObject(options, "options");
    if (options.resolution !== undefined) { validateInteger(options.resolution, "options.resolution", 1); }
    return new IntervalHistogram();
  }
  // (0035) node's: the entry kinds and milestones too (not enumerable).
  function __perfConstants() {
    const c = {};
    for (const [k, v] of [["NODE_PERFORMANCE_GC_MAJOR", 4], ["NODE_PERFORMANCE_GC_MINOR", 1], ["NODE_PERFORMANCE_GC_INCREMENTAL", 8], ["NODE_PERFORMANCE_GC_WEAKCB", 16], ["NODE_PERFORMANCE_GC_FLAGS_NO", 0], ["NODE_PERFORMANCE_GC_FLAGS_CONSTRUCT_RETAINED", 2], ["NODE_PERFORMANCE_GC_FLAGS_FORCED", 4], ["NODE_PERFORMANCE_GC_FLAGS_SYNCHRONOUS_PHANTOM_PROCESSING", 8], ["NODE_PERFORMANCE_GC_FLAGS_ALL_AVAILABLE_GARBAGE", 16], ["NODE_PERFORMANCE_GC_FLAGS_ALL_EXTERNAL_MEMORY", 32], ["NODE_PERFORMANCE_GC_FLAGS_SCHEDULE_IDLE", 64]]) { Object.defineProperty(c, k, { value: v, writable: false, enumerable: true, configurable: false }); }
    for (const [k, v] of [["NODE_PERFORMANCE_ENTRY_TYPE_GC", 0], ["NODE_PERFORMANCE_ENTRY_TYPE_HTTP", 1], ["NODE_PERFORMANCE_ENTRY_TYPE_HTTP2", 2], ["NODE_PERFORMANCE_ENTRY_TYPE_NET", 3], ["NODE_PERFORMANCE_ENTRY_TYPE_DNS", 4], ["NODE_PERFORMANCE_MILESTONE_TIME_ORIGIN_TIMESTAMP", 0], ["NODE_PERFORMANCE_MILESTONE_TIME_ORIGIN", 1], ["NODE_PERFORMANCE_MILESTONE_ENVIRONMENT", 2], ["NODE_PERFORMANCE_MILESTONE_NODE_START", 3], ["NODE_PERFORMANCE_MILESTONE_V8_START", 4], ["NODE_PERFORMANCE_MILESTONE_LOOP_START", 5], ["NODE_PERFORMANCE_MILESTONE_LOOP_EXIT", 6], ["NODE_PERFORMANCE_MILESTONE_BOOTSTRAP_COMPLETE", 7]]) { Object.defineProperty(c, k, { value: v, writable: false, enumerable: false, configurable: false }); }
    return c;
  }
  module.exports = { Performance, PerformanceEntry, PerformanceMark, PerformanceMeasure, PerformanceObserver, PerformanceObserverEntryList, PerformanceResourceTiming, monitorEventLoopDelay, createHistogram, performance, constants: __perfConstants() };
