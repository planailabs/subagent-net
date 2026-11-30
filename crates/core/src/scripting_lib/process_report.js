// (0035) node's `process.report` (internal/process/report) with the fixed
// figures of a script's `process` and `os`: nothing of a machine's. A
// report can't be written (a script has no file system): node's failure to
// open its file, as node reports it.
const { validateBoolean, validateObject, validateString } = __nodeRequire("internal/validators");
const nr = { directory: "", filename: "", compact: false, excludeNetwork: false, signal: "SIGUSR2", reportOnFatalError: false, reportOnSignal: false, reportOnUncaughtException: false, excludeEnv: false };
let sequence = 0;
function synthetic() { const e = new Error("JavaScript Callstack"); e.code = "ERR_SYNTHETIC"; e.name = "Error"; return e; }
function stamp(d) { const p = (n) => String(n).padStart(2, "0"); return `${d.getUTCFullYear()}${p(d.getUTCMonth() + 1)}${p(d.getUTCDate())}.${p(d.getUTCHours())}${p(d.getUTCMinutes())}${p(d.getUTCSeconds())}`; }
function build(err, trigger, filename) {
  const now = new Date();
  const lines = typeof err.stack === "string" ? err.stack.split("\n") : [];
  const versions = {};
  for (const k of Object.keys(process.versions).sort()) { versions[k] = process.versions[k]; }
  const space = () => ({ memorySize: 0, committedMemory: 0, capacity: 0, used: 0, available: 0 });
  const heapSpaces = {};
  for (const k of ["read_only_space", "new_space", "old_space", "code_space", "shared_space", "trusted_space", "new_large_object_space", "large_object_space", "code_large_object_space", "shared_large_object_space", "trusted_large_object_space"]) { heapSpaces[k] = space(); }
  const unlimited = { soft: "unlimited", hard: "unlimited" };
  const userLimits = {};
  for (const k of ["core_file_size_blocks", "data_seg_size_bytes", "file_size_blocks", "max_locked_memory_bytes", "max_memory_size_bytes", "open_files", "stack_size_bytes", "cpu_time_seconds", "max_user_processes", "virtual_memory_bytes"]) { userLimits[k] = { ...unlimited }; }
  const usage = { userCpuSeconds: 0, kernelCpuSeconds: 0, cpuConsumptionPercent: 0, userCpuConsumptionPercent: 0, kernelCpuConsumptionPercent: 0 };
  const report = {
    header: {
      reportVersion: 5, event: "JavaScript API", trigger, filename, dumpEventTime: now.toISOString().slice(0, 19) + "Z", dumpEventTimeStamp: String(now.getTime()), processId: process.pid, threadId: 0, cwd: process.cwd(), commandLine: process.argv.slice(),
      nodejsVersion: process.version, glibcVersionRuntime: "2.42", glibcVersionCompiler: "2.42", wordSize: 64, arch: process.arch, platform: process.platform, componentVersions: versions, release: { ...process.release },
      osName: "Linux", osRelease: "6.0.0", osVersion: "#1 SMP", osMachine: "x86_64", cpus: [{ model: "", speed: 0, user: 0, nice: 0, sys: 0, idle: 0, irq: 0 }], networkInterfaces: [], host: "localhost",
    },
    javascriptStack: { message: `${err.name}${err.code ? ` [${err.code}]` : ""}: ${err.message}`, stack: lines.slice(1).map((l) => l.trim()), errorProperties: err.code ? { code: err.code } : {} },
    javascriptHeap: { totalMemory: 0, executableMemory: 0, totalCommittedMemory: 0, availableMemory: 0, totalGlobalHandlesMemory: 0, usedGlobalHandlesMemory: 0, usedMemory: 0, memoryLimit: 0, mallocedMemory: 0, externalMemory: 0, peakMallocedMemory: 0, nativeContextCount: 1, detachedContextCount: 0, doesZapGarbage: 0, heapSpaces },
    nativeStack: [],
    resourceUsage: { free_memory: 0, total_memory: 0, rss: 0, constrained_memory: 0, available_memory: 0, ...usage, maxRss: 0, pageFaults: { IORequired: 0, IONotRequired: 0 }, fsActivity: { reads: 0, writes: 0 } },
    uvthreadResourceUsage: { ...usage, fsActivity: { reads: 0, writes: 0 } },
    libuv: [],
    workers: [],
    environmentVariables: nr.excludeEnv ? undefined : { ...process.env },
    userLimits,
    sharedObjects: [],
  };
  if (nr.excludeEnv) { delete report.environmentVariables; }
  return report;
}
const report = {
  writeReport(file, err) {
    if (typeof file === "object" && file !== null) { err = file; file = undefined; } else if (file !== undefined) { validateString(file, "file"); }
    if (err === undefined) { err = synthetic(); } else { validateObject(err, "err"); }
    const name = file !== undefined ? file : nr.filename !== "" ? nr.filename : `report.${stamp(new Date())}.${process.pid}.0.${String(++sequence).padStart(3, "0")}.json`;
    __write(`\nFailed to open Node.js report file: ${name}${nr.directory !== "" ? ` directory: ${nr.directory}` : ""} (errno: 30)\n`);
    return "";
  },
  getReport(err) {
    if (err === undefined) { err = synthetic(); } else { validateObject(err, "err"); }
    return build(err, "GetReport", null);
  },
  get directory() { return nr.directory; },
  set directory(dir) { validateString(dir, "directory"); nr.directory = dir; },
  get filename() { return nr.filename; },
  set filename(name) { validateString(name, "filename"); nr.filename = name; },
  get compact() { return nr.compact; },
  set compact(b) { validateBoolean(b, "compact"); nr.compact = b; },
  get excludeNetwork() { return nr.excludeNetwork; },
  set excludeNetwork(b) { validateBoolean(b, "excludeNetwork"); nr.excludeNetwork = b; },
  get signal() { return nr.signal; },
  set signal(sig) { validateString(sig, "signal"); nr.signal = sig; },
  get reportOnFatalError() { return nr.reportOnFatalError; },
  set reportOnFatalError(trigger) { validateBoolean(trigger, "trigger"); nr.reportOnFatalError = trigger; },
  get reportOnSignal() { return nr.reportOnSignal; },
  set reportOnSignal(trigger) { validateBoolean(trigger, "trigger"); nr.reportOnSignal = trigger; },
  get reportOnUncaughtException() { return nr.reportOnUncaughtException; },
  set reportOnUncaughtException(trigger) { validateBoolean(trigger, "trigger"); nr.reportOnUncaughtException = trigger; },
  get excludeEnv() { return nr.excludeEnv; },
  set excludeEnv(b) { validateBoolean(b, "excludeEnv"); nr.excludeEnv = b; },
};
module.exports = { report };
