// The scripts' node:internal/url (the prelude's own JavaScript, not node's), made when first required.
  const { codes: { ERR_INVALID_ARG_TYPE, ERR_INVALID_URL_SCHEME, ERR_INVALID_FILE_URL_HOST, ERR_INVALID_FILE_URL_PATH, ERR_MISSING_ARGS } } = __internalErrors;
  const isURL = (v) => v instanceof URL;
  function getPathFromURLPosix(url) {
    if (url.hostname !== "") { throw new ERR_INVALID_FILE_URL_HOST("linux"); }
    const pathname = url.pathname;
    for (let n = 0; n < pathname.length; n++) {
      if (pathname[n] === "%") {
        const third = pathname.codePointAt(n + 2) | 0x20;
        if (pathname[n + 1] === "2" && third === 102) { throw new ERR_INVALID_FILE_URL_PATH("must not include encoded / characters", url); }
      }
    }
    return pathname.includes("%") ? decodeURIComponent(pathname) : pathname;
  }
  function fileURLToPath(path, options = __kEmptyObject) {
    if (typeof path === "string") { path = new URL(path); } else if (!isURL(path)) { throw new ERR_INVALID_ARG_TYPE("path", ["string", "URL"], path); }
    if (path.protocol !== "file:") { throw new ERR_INVALID_URL_SCHEME("file"); }
    if (options?.windows) { throw new Error("fileURLToPath's windows paths are not available in scripts"); }
    return getPathFromURLPosix(path);
  }
  function pathToFileURL(filepath, options = __kEmptyObject) {
    let resolved = __nodeRequire("path").posix.resolve(filepath);
    if (filepath.charCodeAt(filepath.length - 1) === 47 && resolved[resolved.length - 1] !== "/") { resolved += "/"; }
    const escaped = resolved.replace(/%/g, "%25").replace(/\\/g, "%5C").replace(/\n/g, "%0A").replace(/\r/g, "%0D").replace(/\t/g, "%09").replace(/\?/g, "%3F").replace(/#/g, "%23");
    return new URL("file://" + escaped);
  }
  function urlToHttpOptions(url) {
    const { hostname, pathname, port, username, password, search } = url;
    const options = { __proto__: null, ...url, protocol: url.protocol, hostname: hostname && hostname[0] === "[" ? hostname.slice(1, -1) : hostname, hash: url.hash, search, pathname, path: `${pathname || ""}${search || ""}`, href: url.href };
    if (port !== "") { options.port = Number(port); }
    if (username || password) { options.auth = `${decodeURIComponent(username)}:${decodeURIComponent(password)}`; }
    return options;
  }
  function domainToASCII(domain) { if (arguments.length < 1) { throw new ERR_MISSING_ARGS("domain"); } try { return new URL(`ws://${domain}`).hostname; } catch { return ""; } }
  function domainToUnicode(domain) {
    if (arguments.length < 1) { throw new ERR_MISSING_ARGS("domain"); }
    let ascii;
    try { ascii = new URL(`ws://${domain}`).hostname; } catch { return ""; }
    return ascii.split(".").map((l) => (l.startsWith("xn--") ? __punyDecode(l.slice(4)) : l)).join(".");
  }
  module.exports = {
    URL, URLSearchParams, isURL, fileURLToPath, fileURLToPathBuffer: function fileURLToPathBuffer(path, options = undefined) { return Buffer.from(fileURLToPath(path, options)); }, pathToFileURL, toPathIfFileURL: (p) => (isURL(p) ? fileURLToPath(p) : p),
    domainToASCII, domainToUnicode, urlToHttpOptions,
    unsafeProtocol: new Set(["javascript", "javascript:"]), hostlessProtocol: new Set(["javascript", "javascript:"]),
    slashedProtocol: new Set(["http", "http:", "https", "https:", "ftp", "ftp:", "gopher", "gopher:", "file", "file:", "ws", "ws:", "wss", "wss:"]),
  };
