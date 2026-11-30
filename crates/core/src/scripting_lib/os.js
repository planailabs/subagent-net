// The scripts' node:os (the prelude's own JavaScript, not node's), made when first required.
  // A machine of no one's: node's `os` with the fixed figures `process` and
  // `navigator` have (one CPU, no memory figures, no network).
  const { codes: { ERR_INVALID_ARG_TYPE } } = __internalErrors;
  const signals = { SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGILL: 4, SIGTRAP: 5, SIGABRT: 6, SIGIOT: 6, SIGBUS: 7, SIGFPE: 8, SIGKILL: 9, SIGUSR1: 10, SIGSEGV: 11, SIGUSR2: 12, SIGPIPE: 13, SIGALRM: 14, SIGTERM: 15, SIGCHLD: 17, SIGSTKFLT: 16, SIGCONT: 18, SIGSTOP: 19, SIGTSTP: 20, SIGTTIN: 21, SIGTTOU: 22, SIGURG: 23, SIGXCPU: 24, SIGXFSZ: 25, SIGVTALRM: 26, SIGPROF: 27, SIGWINCH: 28, SIGIO: 29, SIGPOLL: 29, SIGPWR: 30, SIGSYS: 31 };
  const priority = { PRIORITY_LOW: 19, PRIORITY_BELOW_NORMAL: 10, PRIORITY_NORMAL: 0, PRIORITY_ABOVE_NORMAL: -7, PRIORITY_HIGH: -14, PRIORITY_HIGHEST: -20 };
  // (0035) node's: of no prototype, its figures read-only (`signals` frozen).
  const errno = { E2BIG: 7, EACCES: 13, EADDRINUSE: 98, EADDRNOTAVAIL: 99, EAFNOSUPPORT: 97, EAGAIN: 11, EALREADY: 114, EBADF: 9, EBADMSG: 74, EBUSY: 16, ECANCELED: 125, ECHILD: 10, ECONNABORTED: 103, ECONNREFUSED: 111, ECONNRESET: 104, EDEADLK: 35, EDESTADDRREQ: 89, EDOM: 33, EDQUOT: 122, EEXIST: 17, EFAULT: 14, EFBIG: 27, EHOSTUNREACH: 113, EIDRM: 43, EILSEQ: 84, EINPROGRESS: 115, EINTR: 4, EINVAL: 22, EIO: 5, EISCONN: 106, EISDIR: 21, ELOOP: 40, EMFILE: 24, EMLINK: 31, EMSGSIZE: 90, EMULTIHOP: 72, ENAMETOOLONG: 36, ENETDOWN: 100, ENETRESET: 102, ENETUNREACH: 101, ENFILE: 23, ENOBUFS: 105, ENODATA: 61, ENODEV: 19, ENOENT: 2, ENOEXEC: 8, ENOLCK: 37, ENOLINK: 67, ENOMEM: 12, ENOMSG: 42, ENOPROTOOPT: 92, ENOSPC: 28, ENOSR: 63, ENOSTR: 60, ENOSYS: 38, ENOTCONN: 107, ENOTDIR: 20, ENOTEMPTY: 39, ENOTSOCK: 88, ENOTSUP: 95, ENOTTY: 25, ENXIO: 6, EOPNOTSUPP: 95, EOVERFLOW: 75, EPERM: 1, EPIPE: 32, EPROTO: 71, EPROTONOSUPPORT: 93, EPROTOTYPE: 91, ERANGE: 34, EROFS: 30, ESPIPE: 29, ESRCH: 3, ESTALE: 116, ETIME: 62, ETIMEDOUT: 110, ETXTBSY: 26, EWOULDBLOCK: 11, EXDEV: 18 };
  const table = (o) => { const t = Object.create(null); for (const k of Object.keys(o)) { Object.defineProperty(t, k, { value: o[k], writable: false, enumerable: true, configurable: false }); } return t; };
  const constants = Object.create(null);
  Object.defineProperty(constants, "UV_UDP_REUSEADDR", { value: 4, writable: false, enumerable: true, configurable: false });
  for (const [k, v] of [["dlopen", table({ RTLD_LAZY: 1, RTLD_NOW: 2, RTLD_GLOBAL: 256, RTLD_LOCAL: 0, RTLD_DEEPBIND: 8 })], ["errno", table(errno)], ["signals", Object.freeze(table(signals))], ["priority", table(priority)]]) { constants[k] = v; }
  Object.preventExtensions(constants);
  // (0035) As node makes them: its `function`s, its arrows, its checked
  // functions (`wrappedFn`, their `withoutStackTrace` the `checkError` they
  // wrap), the figures that convert to themselves (`Symbol.toPrimitive`).
  const prim = (f, g = (0, () => f())) => { f[Symbol.toPrimitive] = g; return f; };
  const checked = (body) => {
    const checkError = { checkError: function () { return body(); } }.checkError;
    const wrappedFn = function wrappedFn(...args) { return Reflect.apply(checkError, this, args); };
    wrappedFn.withoutStackTrace = checkError;
    return wrappedFn;
  };
  const getAvailableParallelism = { getAvailableParallelism() { return 1; } }.getAvailableParallelism;
  const getFreeMem = { getFreeMem() { return 0; } }.getFreeMem;
  const getTotalMem = { getTotalMem() { return 0; } }.getTotalMem;
  for (const f of [getAvailableParallelism, getFreeMem, getTotalMem]) { Object.defineProperty(f, "name", { value: "" }); }
  const getHomeDirectory = checked(() => "/"), getHostname = checked(() => "localhost"), getUptime = checked(() => Math.floor(performance.now() / 1000));
  const getOSRelease = () => "6.0.0", getOSType = () => "Linux", getOSVersion = () => "#1 SMP", getMachine = () => "x86_64";
  for (const f of [getAvailableParallelism, getFreeMem, getHostname, getOSVersion, getOSType, getOSRelease, getMachine, getHomeDirectory, getTotalMem, getUptime]) { prim(f); }
  function arch() { return "x64"; }
  prim(arch, () => process.arch);
  function platform() { return "linux"; }
  prim(platform, () => process.platform);
  function tmpdir() { return "/tmp"; }
  prim(tmpdir);
  function endianness() { return "LE"; }
  prim(endianness, () => "LE");
  module.exports = {
    arch,
    availableParallelism: getAvailableParallelism,
    cpus: function cpus() { return [{ model: "", speed: 0, times: { user: 0, nice: 0, sys: 0, idle: 0, irq: 0 } }]; },
    endianness,
    freemem: getFreeMem,
    getPriority: function getPriority(pid) { return 0; },
    homedir: getHomeDirectory,
    hostname: getHostname,
    loadavg: function loadavg() { return [0, 0, 0]; },
    networkInterfaces: function networkInterfaces() { return {}; },
    platform,
    release: getOSRelease,
    setPriority: function setPriority(pid, priority) { if (priority === undefined) { priority = pid; } if (typeof priority !== "number") { throw new ERR_INVALID_ARG_TYPE("priority", "number", priority); } const e = new Error("A system error occurred: uv_os_setpriority returned EACCES (permission denied)"); e.code = "ERR_SYSTEM_ERROR"; throw e; },
    tmpdir,
    totalmem: getTotalMem,
    type: getOSType,
    userInfo: function userInfo(options) { return { uid: 0, gid: 0, username: "root", homedir: "/", shell: null }; },
    uptime: getUptime,
    version: getOSVersion,
    machine: getMachine,
  };
  Object.defineProperties(module.exports, {
    constants: { configurable: false, enumerable: true, value: constants },
    EOL: { configurable: true, enumerable: true, writable: false, value: "\n" },
    devNull: { configurable: true, enumerable: true, writable: false, value: "/dev/null" },
  });
