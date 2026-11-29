// The scripts' node:os (the prelude's own JavaScript, not node's), made when first required.
  // A machine of no one's: node's `os` with the fixed figures `process` and
  // `navigator` have (one CPU, no memory figures, no network).
  const { codes: { ERR_INVALID_ARG_TYPE } } = __internalErrors;
  const signals = { SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGILL: 4, SIGTRAP: 5, SIGABRT: 6, SIGIOT: 6, SIGBUS: 7, SIGFPE: 8, SIGKILL: 9, SIGUSR1: 10, SIGSEGV: 11, SIGUSR2: 12, SIGPIPE: 13, SIGALRM: 14, SIGTERM: 15, SIGCHLD: 17, SIGSTKFLT: 16, SIGCONT: 18, SIGSTOP: 19, SIGTSTP: 20, SIGTTIN: 21, SIGTTOU: 22, SIGURG: 23, SIGXCPU: 24, SIGXFSZ: 25, SIGVTALRM: 26, SIGPROF: 27, SIGWINCH: 28, SIGIO: 29, SIGPOLL: 29, SIGPWR: 30, SIGSYS: 31 };
  const priority = { PRIORITY_LOW: 19, PRIORITY_BELOW_NORMAL: 10, PRIORITY_NORMAL: 0, PRIORITY_ABOVE_NORMAL: -7, PRIORITY_HIGH: -14, PRIORITY_HIGHEST: -20 };
  const errno = {};
  for (const [n, name] of __uvErrors) { if (n > -200) { errno[name] = -n; } }
  const constants = Object.freeze({ UV_UDP_REUSEADDR: 4, dlopen: Object.freeze({ RTLD_LAZY: 1, RTLD_NOW: 2, RTLD_GLOBAL: 256, RTLD_LOCAL: 0, RTLD_DEEPBIND: 8 }), errno: Object.freeze(errno), signals: Object.freeze(signals), priority: Object.freeze(priority) });
  const fn = (name, f) => { Object.defineProperty(f, "name", { value: name }); f[Symbol.toPrimitive] = () => f(); return f; };
  module.exports = {
    arch: fn("arch", () => "x64"),
    availableParallelism: fn("availableParallelism", () => 1),
    cpus: fn("cpus", () => [{ model: "", speed: 0, times: { user: 0, nice: 0, sys: 0, idle: 0, irq: 0 } }]),
    endianness: fn("endianness", () => "LE"),
    freemem: fn("freemem", () => 0),
    getPriority: fn("getPriority", (pid) => 0),
    homedir: fn("homedir", () => "/"),
    hostname: fn("hostname", () => "localhost"),
    loadavg: fn("loadavg", () => [0, 0, 0]),
    networkInterfaces: fn("networkInterfaces", () => ({})),
    platform: fn("platform", () => "linux"),
    release: fn("release", () => "6.0.0"),
    setPriority: fn("setPriority", (pid, priority) => { if (priority === undefined) { priority = pid; } if (typeof priority !== "number") { throw new ERR_INVALID_ARG_TYPE("priority", "number", priority); } const e = new Error("A system error occurred: uv_os_setpriority returned EACCES (permission denied)"); e.code = "ERR_SYSTEM_ERROR"; throw e; }),
    tmpdir: fn("tmpdir", () => "/tmp"),
    totalmem: fn("totalmem", () => 0),
    type: fn("type", () => "Linux"),
    userInfo: fn("userInfo", (options) => ({ uid: 0, gid: 0, username: "root", homedir: "/", shell: null })),
    uptime: fn("uptime", () => Math.floor(performance.now() / 1000)),
    version: fn("version", () => "#1 SMP"),
    machine: fn("machine", () => "x86_64"),
  };
  Object.defineProperties(module.exports, {
    constants: { configurable: false, enumerable: true, value: constants },
    EOL: { configurable: true, enumerable: true, writable: false, value: "\n" },
    devNull: { configurable: true, enumerable: true, writable: false, value: "/dev/null" },
  });
