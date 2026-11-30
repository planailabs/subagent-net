//! The `scripting` MCP's pure parts: its tools, the guides `get_skill`
//! serves, the TypeScript declarations of an agent's tools, and the prelude
//! every script runs after (the host API it calls through). No I/O.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::chat::ToolDef;

/// The built-in MCP type a mixture lists to opt in.
pub const MCP: &str = "scripting";
pub const RUN: &str = "scripting.run";
pub const GET_SKILL: &str = "scripting.get_skill";
pub const SEARCH: &str = "scripting.search";
/// A script agent's turn: a run of its type's `main(msg, ctx)` (never
/// offered to a model).
pub const TURN: &str = "scripting.turn";

/// Calls a script makes that aren't tools: logged like any inner call, but
/// never judged by hooks or `approve`. The node answers `now`, `random` and
/// `think`; the hub answers `sleep` when its time comes.
pub const NOW: &str = "__now";
pub const RANDOM: &str = "__random";
pub const SLEEP: &str = "__sleep";
pub const THINK: &str = "__think";
/// Several calls at once (`tools.parallel`): one suspension.
pub const PARALLEL: &str = "__parallel";
/// Regular expressions: pure, run by the node, never logged.
pub const RE: &str = "__re";

/// A call of the host that isn't a tool (see [`NOW`] and the rest).
pub fn internal(name: &str) -> bool {
    name.starts_with("__")
}

/// What a script may use (a mixture's `scripting { … }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// Memory of the interpreter, per run.
    pub memory_mb: u32,
    /// Computation between two calls (a segment).
    pub cpu_ms: u64,
    /// Calls a run may make, all told.
    pub max_calls: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self { memory_mb: 32, cpu_ms: 5000, max_calls: 200 }
    }
}

/// The guides `get_skill` serves (the `tools` one is generated per agent).
pub const GUIDES: &[(&str, &str)] = &[
    ("overview", "what scripting.run is for, and how a run goes"),
    ("tools", "TypeScript declarations of every tool you can call from a script"),
    ("durability", "waits, pauses and restarts: what a run survives"),
    ("language", "the TypeScript a script may use, and what's missing"),
];

/// The `scripting` MCP's tools, as the model is offered them.
pub fn tools() -> Vec<ToolDef> {
    let guides: Vec<String> = GUIDES.iter().map(|(n, d)| format!("- {n}: {d}")).collect();
    vec![
        ToolDef {
            name: RUN.into(),
            description: "Run TypeScript that calls your tools: loops, filters, fan-out, without every intermediate result passing through you. Its result is what the code returns, plus what it logged. Each call it makes is judged like one you'd make (hooks, approvals), and the run survives pauses and restarts. Read scripting.get_skill(\"overview\") before your first script.".into(),
            parameters: json!({"type":"object","properties":{"code":{"type":"string","description":"TypeScript: the body of an async function (`await` and `return` work at its top level)"}},"required":["code"]}),
        },
        ToolDef {
            name: GET_SKILL.into(),
            description: format!("Read a guide to scripting.run:\n{}", guides.join("\n")),
            parameters: json!({"type":"object","properties":{"name":{"type":"string","enum":GUIDES.iter().map(|(n, _)| *n).collect::<Vec<_>>()}},"required":["name"]}),
        },
        ToolDef {
            name: SEARCH.into(),
            description: "Search the tools you can call from a script (by name, description and parameters); returns the TypeScript declarations of the best matches.".into(),
            parameters: json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}),
        },
    ]
}

const OVERVIEW: &str = "\
# scripting.run

`scripting.run { code }` runs TypeScript that calls your tools. Use it when a task is many calls whose \
results you don't need to read one by one: paging through a list, fetching several pages and keeping \
what matters, checking each item of a result, fanning out to child agents. What you get back is what the \
code returns (as JSON) and what it logged with `console.log`; the intermediate results stay in the script.

```ts
const hits = await tools.web.search({ q: \"rquickjs interrupt handler\" });
const pages = await tools.parallel(hits.slice(0, 5).map(h => ({ tool: \"web.fetch\", args: { url: h.url } })));
console.log(`${pages.length} pages`);
return pages.filter(p => p.includes(\"set_interrupt_handler\")).length;
```

- `code` is the body of an async function: `await` and `return` work at its top level.
- Every tool you have is `tools.<server>.<tool>(args)` (scripting.get_skill(\"tools\") lists them with \
their parameters; scripting.search finds some by what they do). A tool's result is its text: \
`JSON.parse` it when it's JSON.
- `agent.spawn(type, prompt)`, `agent.send(to, content)`, `agent.wait(ids)`, `mailbox.take(name, max)`, \
`mailbox.peek(name, max)`, `blob.get(ref)` are the built-ins; `client.<tool>(args)` asks whoever drives \
you, as the client tool would.
- `tools.parallel([{ tool, args }, …])` makes several calls at once and returns their results in order \
(`Promise.all` runs them one after the other).
- A failing call throws `ToolError` (`e.message`, `e.tool`); one a hook or a person refused throws \
`Denied` (`e.message`, `e.by`). Uncaught, the run fails with that error (as node prints it), and the result is \
`{error, console}`: what was logged before is kept.
- Each call is judged as if you made it: hooks see it, `approve` asks a person. A call that waits (an \
approval, a client's answer, a child) makes the run wait; nothing is lost meanwhile.
- `now()` is the time (unix ms), `random()` a number in [0, 1), `sleep(\"10m\")` waits (durably); `setTimeout` and \
`setInterval` work too, waiting durably when nothing else is left to run.
- Read scripting.get_skill(\"language\"): it's a subset of TypeScript, and regular expressions are `re.*`.";

const DURABILITY: &str = "\
# What a run survives

A run is part of your log: each call it makes, and each result, is logged like a call of yours. So a run \
goes on after anything that stops you:

- **Waits:** a call waiting for an approval, a client's answer (`client.*`) or children (`agent.wait`) \
makes the run wait; you need no node meanwhile. `sleep(\"2h\")` too: the hub wakes the run when it's time; and a run \
waiting only for timers (`setTimeout`, `setInterval`) sleeps the same way, until the earliest is due.
- **Pauses:** a quick or safe pause lets running calls finish and starts no new one; the run stops at its \
next call and goes on when you're resumed. A hard pause aborts running calls: they throw `ToolError` \
when the run goes on, unless they're safe to run again.
- **Restarts:** after a crash or a move to another node, the run is rebuilt from its log (the code runs \
again and gets each logged result back, without calling again) and goes on from where it was.
- So keep a script deterministic: the time is `now()` and randomness `random()` (both logged); \
`Date` and `Math.random` are on them, and so are timers.
- Limits: a run may make a limited number of calls (`max_calls`), and compute only so long between two \
calls; past a limit it fails.";

const LANGUAGE: &str = "\
# The language

Scripts are TypeScript, run by a small interpreter (types are stripped, not checked). It aims to behave as node 22 does, \
with strict mode's semantics.

There: `let`/`const`/`var` (block-scoped `let`/`const` and classes; assigning a `const`, a class's name inside it \
or a named function expression's own name is a `TypeError`), functions (also nested, with `arguments`), \
arrow functions, closures, classes (`extends` any expression: `extends ns.Base`, `extends mixin(B)`), class expressions, \
`super(…)`, `super.method()`, `super.x = v`, `instanceof`, fields \
(`x = 1;`, `static y = 2;`, computed, private `#x` fields and methods, `#x in o`; a class a factory makes has private names of its own), \
`static { }` blocks, TypeScript's parameter properties (`constructor(private name: string)`) and enums, getters and \
setters (in classes and object literals, symbol-keyed too; they may call tools), `async`/`await` (at the top level too, `for await`), \
generators, `async` generators, `Symbol.iterator`/`Symbol.asyncIterator` (also as getters), `&&=`/`||=`/`??=`, \
destructuring (nested, defaults, computed keys, `...rest`, assignment to existing names and members), spread, optional chaining, `??`, \
template literals and tagged templates (``tag`…` ``, `strings.raw`, `String.raw`), labelled `break`/`continue`, \
`try`/`catch`/`finally`, `for`/`for…of`/`for…in`/`while`/`do`/`switch`, `delete`; \
**regular expressions** (literals and `new RegExp`, flags `dgimsuvy`, named groups, lookbehind, `\\p{…}`, `exec`/`test`/`lastIndex`, \
`match`/`matchAll`/`replace`/`replaceAll` (`$1`, `$<name>`, a function)/`split`/`search`), BigInt (`123n`, `BigInt(x)`, \
`BigInt.asIntN`), `Intl` (NumberFormat with currency/percent/unit/compact, DateTimeFormat with styles and IANA time zones, \
PluralRules, RelativeTimeFormat, ListFormat, Collator (`usage: \"search\"` with ICU's search collations too), DisplayNames, \
Segmenter, Locale; the Chinese and Korean calendars as node's ICU computes them) with real locale data, \
`toLocaleString` of numbers, BigInts and dates and `localeCompare` through it; \
strings as JavaScript has them (UTF-16: an emoji is two units, `[...s]` iterates code points; text from tools comes and goes \
back exactly); arrays with holes, `copyWithin`; wrapper objects (`new String(s)`, `new Number(n)`, `Object(1)`: `typeof` \
`\"object\"`, `[String: 'x']`; `class X extends String`); \
**iterator helpers** (`Iterator`, `Iterator.from`, `class X extends Iterator`, and on generators and every built-in \
iterator: `map`/`filter`/`take`/`drop`/`flatMap`, lazy, and `reduce`/`toArray`/`forEach`/`some`/`every`/`find`; their \
callbacks may call tools); \
`Set` (with `union`, `intersection`, …), `Map`, `WeakMap`, `WeakSet`, `WeakRef`, `Object.groupBy`/`Map.groupBy`, `structuredClone`, \
`Object.defineProperty`/`defineProperties`/`getOwnPropertyDescriptor(s)` (writable, enumerable, configurable, getters), \
`Object.freeze`/`seal`/`preventExtensions` (assigning what they forbid is a `TypeError`), `Object.create`, \
`Object.getPrototypeOf`/`setPrototypeOf`, `Proxy` (every trap: get, set, has, deleteProperty, apply, construct, ownKeys, \
getOwnPropertyDescriptor, defineProperty, getPrototypeOf, setPrototypeOf, isExtensible, preventExtensions, called where \
JavaScript calls them, with its invariant checks, also by the array methods on a proxy of an array and by listings) and `Reflect`, \
subclasses of the built-ins (`class X extends Array`, `Map`, `Set`, `Promise`, `Error`, `RegExp`, …: real arrays, maps and \
promises of class `X`; `map`/`filter`/`then` give an `X` again, as `Symbol.species` says, typed arrays' too; `await` calls \
a promise subclass's own `then`), `arguments` (an arguments object, \
strict mode's), `globalThis` (the script's own globals: the built-ins, the host's API, top-level `var`s and functions; \
`globalThis.x = 1` makes `x` a global; the host's own helpers are none of a script's: a name node doesn't define, \
`__subtle` or `__format` say, is node's `ReferenceError`, of `typeof` `\"undefined\"`), \
**timers**: `setTimeout`, `setInterval`, `setImmediate` and their `clear…` (they fire after the promise callbacks, in deadline \
order, in node's usual order with `setImmediate` (an immediate set at the top level runs before a `setTimeout(…, 0)` set \
with it, as it mostly does in node; from a timer's callback the immediates run first); timers in parallel overlap; a run with \
only timers left waits durably, one logged sleep until the earliest, and survives restarts; the run doesn't end while one is \
pending: an interval never cleared keeps it going, as it keeps node's process, until a limit ends it, and the error says so; \
`Timeout` objects show node's fields), `await new Promise((r) => setTimeout(r, 1000))`, \
`AbortController`/`AbortSignal` (`abort(reason)`, `reason`, `throwIfAborted()`, `onabort`, `AbortSignal.timeout(ms)` on the \
timers, `AbortSignal.any`), `EventTarget`/`Event`/`CustomEvent` (`once`, `signal`, `preventDefault`), `DOMException` (as node has \
them, down to their prototypes' members), `performance` (`now()`, `timeOrigin`, `mark`/`measure`/`getEntries…`/`clearMarks`, \
`timerify`, `eventLoopUtilization`, on the logged clock), `navigator`, `crypto.randomUUID()` and `crypto.getRandomValues()` \
(on the logged randomness), `crypto.subtle` (node's SubtleCrypto: `digest`, `encrypt`/`decrypt` with AES-GCM/CBC/CTR and \
RSA-OAEP, `sign`/`verify` with HMAC, RSASSA-PKCS1-v1_5, RSA-PSS, ECDSA (P-256, P-384), Ed25519 and Ed448, `wrapKey`/ \
`unwrapKey` (AES-KW too), `generateKey`, `importKey`/`exportKey` (raw, pkcs8, spki, jwk), `deriveBits`/`deriveKey` with ECDH, \
X25519, X448, HKDF and PBKDF2; `CryptoKey`; `crypto` a `Crypto`), \
the web streams (`ReadableStream` with byte streams and BYOB readers, `WritableStream`, `TransformStream`, the queuing \
strategies, `TextEncoderStream`/`TextDecoderStream`; node's own code), `MessageChannel`/`MessagePort`/`MessageEvent` \
(messages cloned as `structuredClone` clones them, `transfer` moving buffers and ports, delivered on the event loop in \
node's order: after the timers that are due, before the immediates; a port with a listener keeps the run going, as it \
keeps node's process, until `close()` or `unref()`), `BroadcastChannel` (among the run's own), `Headers` and `FormData` \
(undici's, node's), typed arrays, `ArrayBuffer` (resizable too: `maxByteLength`, `resize`, length-tracking views; a \
detached or out-of-bounds view's operations V8's `TypeError`s), `DataView`, `TextEncoder`/`TextDecoder`, `atob`/`btoa`, `URL` and `URLSearchParams`, \
`escape`/`unescape`, `encodeURIComponent` and the like, `Symbol()`/`Symbol.for`, `queueMicrotask`, \
promises (`new Promise`, `Promise.all`/`allSettled`/`race`/`any`/`withResolvers`, `AggregateError`; callbacks and `await` \
continuations run as microtasks in JavaScript's order), the String, Array, Object, Math, Number, JSON (`stringify`'s \
replacer and indentation, `parse`'s reviver) methods, `Error` and its subclasses (`name`, `message`, `cause`, `stack`; \
what the interpreter throws is caught as one of them, worded as V8 words it), `f.call`/`apply`/`bind`, \
`String(f)` (a function's source), functions named by where they stand, `-0`.

`Date` is there, in UTC, on the logged clock (`now()`, unix ms), with node's parsing, formatting (`toString`, \
`toISOString`, `toLocaleString` through `Intl`), getters and setters; `Math.random()` is `random()`, logged.

`console.log` (and `info`, `warn`, `error`, `debug`, `dir`, `table`, `assert`, `group`, `count`, `time`/`timeEnd`/`timeLog`) \
writes values as node does (`util.inspect`: `{ a: 1 }`, `[ 1, 'x' ]`, `Map(1) { 'k' => 1 }`, `Point { x: 1 }`, `%s`/`%d`/`%o` \
(hidden properties too) as well; `console.table`'s box drawing), calling an object's own inspection \
(`[Symbol.for('nodejs.util.inspect.custom')](depth, options, inspect)`, as node calls it; `console.dir` doesn't); node's host \
objects (`EventTarget`, `AbortSignal`, `Event`, `performance`, `Timeout`, …) carry node's internal symbols \
(`Symbol(kEvents)`, `Symbol(refed)`, …) and inspect themselves as node's do. Errors' `stack` (V8's accessor; \
`Error.captureStackTrace(obj, fn)` too) says where each frame is: \
`at f (script:LINE:COL)`, lines of your code only (your top level unnamed, `at script:4:7`, as a module's in node; the \
host's own frames are left out, as node's own would be), with the `async` functions waiting at `await` for it \
(`at async g (script:…)`, `at async Promise.all (index 0)`) and the built-in a callback runs in (`at Array.map (<anonymous>)`, \
`at Timeout._onTimeout (…)`, node's own frames below a timer's, an immediate's, a tick's or a `queueMicrotask` callback, and \
above the script's for node's errors of `atob`, `TextDecoder`, `URL`, `crypto.getRandomValues`, `Buffer.from`), as V8's are, \
with V8's names (`at Object.f`, an arrow called as `o.f()` too, `at withRetry.retries` for a function assigned there, \
`at Object.named [as m]`) and the `async` callers of a `.then` callback (what awaits its promise).

`process` is there, a fixed and safe one with every member node 22's has (in its order, its functions of node's names \
and lengths): `platform` `linux`, `arch` `x64`, node 22's `version`/`versions`/`release`/`config`/`features`/ \
`allowedNodeEnvironmentFlags`, `pid` 1, `getuid()`/`getgid()` (and the effective ones) 1000, `getgroups()` `[1000]`, `argv` \
`['node', 'script']`, an empty `env` of the run's own, `cwd()` `/`, `hrtime()`/`hrtime.bigint()`/`uptime()` \
on the logged clock, `nextTick` (in node's order: after the promise callbacks of the top level, first after a timer's \
callback), `emitWarning` (printed as node prints it), `ref`/`unref`, `getBuiltinModule` (the modules below), \
`setUncaughtExceptionCaptureCallback`, `finalization`, `report` (`getReport()` a report of these fixed figures), \
`stdout`/`stderr`/`stdin` node's own streams (a `Writable` and a `Readable`, made when first used): what is written goes \
into the console, without a line break of its own (they are pipes: `isTTY` and `columns` undefined, a write's callback \
called after it), `stdin` a pipe with nothing in it (it ends in the loop's poll phase: `for await (const c of \
process.stdin)` reads nothing), node's EventEmitter methods \
(`on`, `once`, `off`, `emit`, …; `beforeExit` and `exit` are emitted at the end, `exit` with 1 on a failure), \
`on('uncaughtException')`/`on('unhandledRejection')` (their listeners get what nothing caught, and the run goes on, as \
node's), `exitCode`, and `exit(code)`: it ends the run at once (no timer, no `finally` runs), with what was logged; \
`exit()`/`exit(0)` is a run that returned nothing, any other code (or an `exitCode` left at the end) fails the run. \
There is nothing of the machine's behind it: `memoryUsage()`, `cpuUsage()`, `resourceUsage()`, `constrainedMemory()` \
and `availableMemory()` are zeros, `kill` finds no process, `chdir` no directory, `abort()` is `exit(134)`, \
`binding`/`_linkedBinding`/`dlopen` find no binding or addon, `loadEnvFile` no file, the id setters fail with `EPERM`, \
`execve` has no program to run (it fails, as node's does, ending the run with 134), `report.writeReport()` can't \
write its file (as node on a read-only file system), `_getActiveHandles()`/`_getActiveRequests()`/ \
`getActiveResourcesInfo()` are empty.

A run that fails (an uncaught error, a rejection nothing handled, a limit) fails with the error as node prints it \
(`Error: boom\n    at script:3:7 {\n  code: 'X'\n}`; a rejection of what is no error in node's `UnhandledPromiseRejection` \
words), and keeps what it logged before: `scripting.run`'s result is then `{error, console}`.

The locale is always `en-US` and the time zone always `UTC` unless a script names others, and `navigator` is fixed \
(`userAgent` `Node.js/22`, `language` `en-US`, `platform` `Linux x86_64`, `hardwareConcurrency` 1): the machine a run is on \
never shows (a run replays alike anywhere).

`Buffer` is node's (`Buffer.from(s, 'base64')`, `hex`, `base64url`, `latin1`, `utf16le`, …; `alloc`, `concat`, \
`compare`, `byteLength`, `toString(enc, start, end)`, `subarray`/`slice` sharing memory, every `read…`/`write…`, \
`indexOf`, `fill`, `copy`, `swap16`, `<Buffer 68 69>`; small ones share node's 8 KiB pool, `byteOffset`s as node's), \
`Blob`/`File` (`stream()` too, a part at a time), `SharedArrayBuffer` (growable) and `Atomics` (one thread: `Atomics.wait` \
that would block blocks the run until its timeout, a durable sleep, `\"timed-out\"`; without a timeout for ever, as it blocks \
node's main thread; `Atomics.waitAsync`'s promise is fulfilled by `Atomics.notify` or at its timeout if the run is still \
going then), `ArrayBuffer`'s `transfer()` and `structuredClone`'s `transfer` (what they move is detached, as V8's). A sort's \
comparator is called as V8 calls it (TimSort's order for arrays, the merge sort's for typed arrays), and without one an item \
that converts by code of its own (a `toString`) is converted at each comparison, as V8 converts it. \
node's modules are there: `import … from \"node:util\"` (or `\"util\"`) in a script agent's file, `await import(\"node:util\")` \
anywhere (a static `import` in `scripting.run`'s code, a function's body, is a `SyntaxError`, as in node): `assert` and \
`assert/strict` (node's own code and messages, diffs too), `buffer`, `console`, `crypto` (node's own code, on pure-Rust \
primitives: `createHash`/`createHmac`/`hash` with md5, sha1, sha224, sha256, sha384, sha512 and its truncations; \
`createCipheriv`/`createDecipheriv` with AES-128/192/256 in CBC, CTR, ECB and GCM and ChaCha20-Poly1305; `sign`/`verify` \
and `createSign`/`createVerify` with RSA (PKCS#1 v1.5, PSS), rsa-pss keys (and their restrictions), DSA, ECDSA (P-256, \
P-384), Ed25519 and Ed448; `publicEncrypt`/`privateDecrypt`/`privateEncrypt`/`publicDecrypt`; `generateKeyPair(Sync)` of \
rsa (from 512 bits), rsa-pss, dsa, dh, ec, ed25519, ed448, x25519 and x448 keys; `createPublicKey`/`createPrivateKey`/ \
`createSecretKey`/`KeyObject` with PEM, DER (pkcs1, pkcs8, spki, sec1, encrypted pkcs8) and JWK; `createECDH`/`ECDH`, \
`createDiffieHellman`/`getDiffieHellman` (the MODP groups), `diffieHellman` (EC, DH, X25519, X448); AES key wrap \
(`id-aes128-wrap`, `…-wrap-pad`, crypto.subtle's AES-KW); `Certificate` (SPKAC); `X509Certificate`; `pbkdf2`, `hkdf`, `scrypt`, `generatePrime`, \
`checkPrime`; `randomUUID`, `randomBytes`, `randomInt`, `getRandomValues` and every key pair's and signature's randomness on \
the logged randomness; `getCiphers`/`getHashes`/`getCurves` list what there is; OpenSSL's errors as node words them), `events` (`EventEmitter`, `once`, `on`, `errorMonitor`, …), `os` (fixed figures: \
`linux`, one CPU, `homedir()` `/`, no memory figures), `path` and `path/posix` (`path.win32` too), `perf_hooks`, \
`process`, `querystring`, `stream` (node's own code: `Readable`, `Writable`, `Duplex`, `Transform`, `PassThrough`, \
`pipeline`, `finished`, `compose`, the operators, `Readable.from`/`toWeb`/`fromWeb`) with `stream/promises`, `stream/web` \
and `stream/consumers` (and node's `_stream_*`), `string_decoder`, `timers` and `timers/promises` (`setInterval`'s async iterator, `scheduler`), \
`url` (`parse`, `format`, `resolve`, `fileURLToPath`, …), `util` (`inspect`, `format`, `promisify`, `callbackify`, \
`types`, `isDeepStrictEqual`, `deprecate`, `inherits`, `parseArgs`, `styleText`, `parseEnv`, `getCallSites`, \
`formatWithOptions`, `MIMEType`/`MIMEParams`, `diff`, `inspect`'s `colors`/`compact`/`sorted`/`getters`/`numericSeparator`/`showHidden` (the \
built-ins' own members too, as node lists them) and `inspect.defaultOptions`, which \
`console.log` follows, …) and `util/types`. A module's `import`s run before its body; `import.meta` is that of \
`/script.mjs` (`url` `file:///script.mjs`, `dirname` `/`, `resolve`). A module that needs \
a machine (`fs`, `child_process`, `net`, `http`, `worker_threads`, …) fails to import (`ERR_UNKNOWN_BUILTIN_MODULE`, saying \
so), and so does a package or a file (`ERR_MODULE_NOT_FOUND`): there are none. `require`, `module`, `__dirname` are not \
defined, as in an ES module. \
Not there: `eval`/`new Function`, decorators, `using` declarations (node 22 has none: a `SyntaxError`), `fetch` (and \
`Request`, `Response`, `WebSocket`), `WebAssembly`, `path.matchesGlob`, `assert.CallTracker`. `sleep(\"10m\")` pauses the whole run (timers fire after it); \
`await new Promise((r) => setTimeout(r, ms))` lets other timers run meanwhile. \
The older `re.*` helpers still work: `re.test(pattern, text, flags?)`, `re.match`, `re.matchAll`, `re.replace` \
(`$1` refers to a group), `re.split`. `Promise.all` works, but runs tool calls one after the other: use \
`tools.parallel` for calls at once. A tool call may be made anywhere, also in a plain callback \
(`xs.map((x) => tools.a.b(x))`: there it gives its result, not a promise), a sort's comparator, a replacer, a reviver, \
a `replace` function, a `.then` callback, a getter, setter, `toString()` or `next()`, a proxy's trap, and a generator's body.\n\
\
Intended differences from node (by design): the built-in prototypes, error classes and functions are frozen \
(`Array.prototype.x = …` is a `TypeError`, and so is `Error.stackTraceLimit = n`; reflected, they list node's members but say so: \
`Object.isFrozen(Array.prototype)`, their members neither writable nor configurable); `process` is the fixed one above \
(its `pid`, ids, `argv`, `env`, `execPath` `node`, `cwd()`, handles and figures are no machine's, its signal, binding, \
file-system and id calls fail; `moduleLoadList` is what node has loaded when a script starts; `stdout`, `stderr` and \
`stdin` are node's `Writable` and `Readable`, not its `net.Socket`: no socket members; `os` has the same fixed figures); node's modules are those above (no file system, network, processes or threads); \
what stands in for node's built-ins written in JavaScript (`setTimeout`, `EventTarget`, `process.nextTick`, …) writes as \
native code (`String(f)`), not as node's source; a failed run's error is what node prints of it without the source line \
and caret above it and node's version below; the code runs in strict mode; there is no `fetch` (the network is reached \
only through the mixture's governed tools); times are the logged clock's whole milliseconds counted from the run's first \
reading of it, not the machine's (a `Timeout`'s `_idleStart`, `performance.now()`, an event's `timeStamp` and \
`console.time` are whole milliseconds, `performance.nodeTiming`'s start-up figures are 0, `eventLoopUtilization()` counts \
all of the time as active, and a timer due within a millisecond fires without waiting that millisecond); the `Timeout` \
objects' `asyncId`s count the run's own resources only (node's all of its process's); a `setImmediate` and a 1 ms \
`setTimeout` set together at the top level always run in one fixed order (the immediate first), where node's varies (and a 1 ms \
`setTimeout` always before the messages of a `MessagePort`); there is no `WebAssembly` (scripts orchestrate tools, and a wasm \
memory would swell every snapshot of a run); `crypto` has what node's has on the algorithms above only: its other ciphers, \
digests and curves throw (or are not listed), and what needs randomness (a signature's, an ECDSA or DSA nonce, a PSS salt, \
a key pair, a Diffie-Hellman prime) draws it from the logged randomness (signatures and keys differ from node's as two of \
node's own do); there is no \
zlib, so no `CompressionStream`/`DecompressionStream` (and `node:stream/web` has none); a web stream can't be transferred \
through a `MessagePort`; a `MessagePort` moved in a `transfer` list may be nested in plain objects and arrays of the message \
only.";

/// A guide by name, for an agent with these tools (client tools named in `client`).
pub fn guide(name: &str, tools: &[ToolDef], client: &[String]) -> Option<String> {
    Some(match name {
        "overview" => OVERVIEW.to_string(),
        "durability" => DURABILITY.to_string(),
        "language" => LANGUAGE.to_string(),
        "tools" => format!("# Your tools in a script\n\n```ts\n{}```\n", declarations(tools, client)),
        _ => return None,
    })
}

/// A property name as TypeScript and JavaScript take it.
fn prop(name: &str) -> String {
    let ident = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    if ident { name.to_string() } else { serde_json::to_string(name).unwrap() }
}

/// A JSON schema as a TypeScript type (as far as it says; `unknown` beyond).
fn ts_type(s: &Value, depth: usize) -> String {
    if depth > 6 {
        return "unknown".into();
    }
    if let Some(e) = s.get("enum").and_then(Value::as_array) {
        return e.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" | ");
    }
    for k in ["anyOf", "oneOf"] {
        if let Some(alts) = s.get(k).and_then(Value::as_array) {
            return alts.iter().map(|a| ts_type(a, depth + 1)).collect::<Vec<_>>().join(" | ");
        }
    }
    let one = |t: &str| -> String {
        match t {
            "string" => "string".into(),
            "number" | "integer" => "number".into(),
            "boolean" => "boolean".into(),
            "null" => "null".into(),
            "array" => {
                let item = s.get("items").map_or("unknown".into(), |i| ts_type(i, depth + 1));
                if item.contains(' ') { format!("({item})[]") } else { format!("{item}[]") }
            }
            "object" => object_type(s, depth),
            _ => "unknown".into(),
        }
    };
    match s.get("type") {
        Some(Value::String(t)) => one(t),
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).map(one).collect::<Vec<_>>().join(" | "),
        _ if s.get("properties").is_some() => object_type(s, depth),
        _ => "unknown".into(),
    }
}

fn object_type(s: &Value, depth: usize) -> String {
    let Some(props) = s.get("properties").and_then(Value::as_object).filter(|p| !p.is_empty()) else {
        return "Record<string, unknown>".into();
    };
    let required: Vec<&str> = s.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let fields: Vec<String> = props
        .iter()
        .filter(|(k, _)| *k != "_reason")
        .map(|(k, v)| format!("{}{}: {}", prop(k), if required.contains(&k.as_str()) { "" } else { "?" }, ts_type(v, depth + 1)))
        .collect();
    format!("{{ {} }}", fields.join("; "))
}

/// A description as a doc comment, indented.
fn doc(description: &str, indent: &str) -> String {
    let d = description.trim();
    if d.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = d.replace("*/", "* /").lines().map(|l| format!("{indent} * {l}").trim_end().to_string()).collect();
    format!("{indent}/**\n{}\n{indent} */\n", lines.join("\n"))
}

/// The MCP tools of a tool list, by server: `(server, [(tool, def)])`.
fn by_server<'a>(tools: &'a [ToolDef], client: &[String]) -> Vec<(&'a str, Vec<(&'a str, &'a ToolDef)>)> {
    let mut out: Vec<(&str, Vec<(&str, &ToolDef)>)> = vec![];
    for t in tools {
        let Some((server, tool)) = t.name.split_once('.') else { continue };
        if server == MCP || client.contains(&t.name) {
            continue;
        }
        match out.iter_mut().find(|(s, _)| *s == server) {
            Some((_, v)) => v.push((tool, t)),
            None => out.push((server, vec![(tool, t)])),
        }
    }
    out
}

/// The built-ins scripts reach, as the prelude has them:
/// (object, method, parameters, the built-in, its arguments as code).
const BUILTINS: &[(&str, &str, &str, &str, &str)] = &[
    ("agent", "spawn", "type: string, prompt: string", "spawn_agent", "{ type: type, prompt: prompt }"),
    ("agent", "send", "to: string, content: string", "send_message", "{ to: to, content: content }"),
    ("agent", "wait", "ids: string[]", "wait_for", "{ ids: ids }"),
    ("agent", "list", "", "list_agents", "{}"),
    ("agent", "types", "", "list_types", "{}"),
    ("mailbox", "take", "name: string, max?: number", "mailbox_take", "{ name: name, max: max }"),
    ("mailbox", "peek", "name: string, max?: number", "mailbox_peek", "{ name: name, max: max }"),
    ("blob", "get", "ref: string", "blob_get", "{ ref: ref }"),
];

/// TypeScript declarations of what a script can call, for an agent with
/// these tools (client tools named in `client`).
pub fn declarations(tools: &[ToolDef], client: &[String]) -> String {
    let mut out = String::from("declare const tools: {\n");
    for (server, ts) in by_server(tools, client) {
        out += &format!("  {}: {{\n", prop(server));
        for (tool, t) in ts {
            out += &doc(&t.description, "    ");
            out += &format!("    {}(args: {}): Promise<string>;\n", prop(tool), ts_type(&t.parameters, 0));
        }
        out += "  };\n";
    }
    out += "  /** Several calls at once; their results in order (throws the first error). */\n";
    out += "  parallel(calls: { tool: string; args: object }[]): Promise<string[]>;\n};\n";
    let has = |b: &str| tools.iter().any(|t| t.name == b);
    let mut objects: Vec<&str> = vec![];
    for (obj, ..) in BUILTINS {
        if !objects.contains(obj) {
            objects.push(obj);
        }
    }
    for obj in objects {
        let methods: Vec<String> = BUILTINS
            .iter()
            .filter(|(o, _, _, b, _)| *o == obj && has(b))
            .map(|(_, m, params, b, _)| format!("{}  {m}({params}): Promise<any>;\n", doc(&tools.iter().find(|t| t.name == *b).unwrap().description, "  ")))
            .collect();
        if !methods.is_empty() {
            out += &format!("declare const {obj}: {{\n{}}};\n", methods.concat());
        }
    }
    let clients: Vec<&ToolDef> = tools.iter().filter(|t| client.contains(&t.name)).collect();
    if !clients.is_empty() {
        out += "/** Asks whoever drives you; the run waits for the answer. */\ndeclare const client: {\n";
        for t in clients {
            out += &doc(&t.description, "  ");
            out += &format!("  {}(args: {}): Promise<string>;\n", prop(&t.name), ts_type(&t.parameters, 0));
        }
        out += "};\n";
    }
    out += "declare function now(): number;\ndeclare function random(): number;\n/** \"30s\", \"10m\", \"2h\", \"1d\" (or milliseconds). */\ndeclare function sleep(d: string | number): Promise<void>;\n";
    out += "declare const re: {\n  test(pattern: string, text: string, flags?: string): boolean;\n  match(pattern: string, text: string, flags?: string): string[] | null;\n  matchAll(pattern: string, text: string, flags?: string): string[][];\n  replace(pattern: string, text: string, replacement: string, flags?: string): string;\n  split(pattern: string, text: string, flags?: string): string[];\n};\n";
    out += "declare class ToolError extends Error { tool: string }\ndeclare class Denied extends Error { by: string }\n";
    out
}

/// The JavaScript every script runs after: the host API, built on the one
/// external function `__call(name, argsJson)`, which answers JSON text of
/// `{ok: true, value}` or `{ok: false, kind, error, by?, tool?}`
/// ([`host_answer`]). Only text crosses: arguments go as JSON, answers come
/// back as JSON. `console.*` is collected in `__logs`.
pub fn prelude(tools: &[ToolDef], client: &[String]) -> String {
    let mut js = String::from(
        "var ToolError = class ToolError extends Error { constructor(message, tool) { super(message); this.name = \"ToolError\"; this.tool = tool; } };\n\
         var Denied = class Denied extends Error { constructor(message, by) { super(message); this.name = \"Denied\"; this.by = by; } };\n\
         function __u(r) { if (r.ok) { return r.value; } if (r.kind === \"denied\") { throw new Denied(r.error, r.by); } throw new ToolError(r.error, r.tool); }\n\
         function __c(name, args) { return __u(JSON.parse(__call(name, JSON.stringify(args === undefined ? {} : args)))); }\n\
         const __logs = [];\n\
         let __indent = \"\";\n\
         const __counts = new Map();\n\
         let __open = false;\n\
         function __write(s) { if (s === \"\") { return; } const parts = s.split(\"\\n\"); if (!__open) { __logs.push(\"\"); } __logs[__logs.length - 1] += parts[0]; for (let i = 1; i < parts.length; i++) { __logs.push(parts[i]); } __open = parts[parts.length - 1] !== \"\"; if (!__open) { __logs.pop(); } }\n\
         function __log(text) { __write((__indent === \"\" ? text : text.split(\"\\n\").map((l) => __indent + l).join(\"\\n\")) + \"\\n\"); }\n\
         var console = {\n\
         \x20 log: (...xs) => __log(__consoleFormat(...xs)), info: (...xs) => __log(__consoleFormat(...xs)), debug: (...xs) => __log(__consoleFormat(...xs)),\n\
         \x20 warn: (...xs) => __log(__consoleFormat(...xs)), error: (...xs) => __log(__consoleFormat(...xs)),\n\
         \x20 dir: (...a) => { const [x, o] = a; __log(__inspect(x, o && o.depth !== undefined ? o.depth : 2, { customInspect: false, ...o })); },\n\
         \x20 time: (label = undefined) => { const l = label === undefined ? \"default\" : String(label); if (!__timers.has(l)) { __timers.set(l, performance.now()); } },\n\
         \x20 timeEnd: (label = undefined) => { const l = label === undefined ? \"default\" : String(label); if (__timers.has(l)) { __log(l + \": \" + __elapsed(performance.now() - __timers.get(l))); __timers.delete(l); } },\n\
         \x20 timeLog: (label = undefined, ...xs) => { const l = label === undefined ? \"default\" : String(label); if (__timers.has(l)) { __log(__consoleFormat(l + \": \" + __elapsed(performance.now() - __timers.get(l)), ...xs)); } },\n\
         \x20 trace: (...xs) => __log(\"Trace: \" + __consoleFormat(...xs)),\n\
         \x20 assert: (...a) => { const [ok, ...xs] = a; if (!ok) { __log(xs.length === 0 ? \"Assertion failed\" : typeof xs[0] === \"string\" ? __consoleFormat(\"Assertion failed: \" + xs[0], ...xs.slice(1)) : __consoleFormat(\"Assertion failed:\", ...xs)); } },\n\
         \x20 clear: () => {},\n\
         \x20 count: (label = undefined) => { const l = label === undefined ? \"default\" : String(label); const n = (__counts.get(l) || 0) + 1; __counts.set(l, n); __log(l + \": \" + n); },\n\
         \x20 countReset: (label = undefined) => { __counts.set(label === undefined ? \"default\" : String(label), 0); },\n\
         \x20 group: (...xs) => { if (xs.length > 0) { __log(__consoleFormat(...xs)); } __indent += \"  \"; },\n\
         \x20 groupEnd: () => { __indent = __indent.slice(2); },\n\
         \x20 table: (...a) => __log(__table(a[0], a[1])),\n\
         \x20 dirxml: (...xs) => __log(__consoleFormat(...xs)),\n\
         \x20 groupCollapsed: (...xs) => { if (xs.length > 0) { __log(__consoleFormat(...xs)); } __indent += \"  \"; },\n\
         \x20 _stdoutErrorHandler: (0, (err) => {}), _stderrErrorHandler: (0, (err) => {}), _ignoreErrors: true, _times: undefined,\n\
         \x20 Console: undefined,\n\
         \x20 profile: () => {}, profileEnd: () => {}, timeStamp: () => {},\n\
         \x20 context: (name) => ({ dir: console.dir, dirXml: console.dirxml, table: console.table, groupEnd: console.groupEnd, clear: console.clear, count: console.count, countReset: console.countReset, profile: console.profile, profileEnd: console.profileEnd, timeLog: console.timeLog, debug: console.debug, error: console.error, info: console.info, log: console.log, warn: console.warn, trace: console.trace, group: console.group, groupCollapsed: console.groupCollapsed, assert: console.assert, time: console.time, timeEnd: console.timeEnd, timeStamp: console.timeStamp }),\n\
         \x20 createTask: (...a) => ({ run: (f) => f() }),\n\
         \x20 _stdout: undefined, _stderr: undefined,\n\
         };\n\
         Object.setPrototypeOf(console, {});\n\
         for (const k of [\"_stdoutErrorHandler\", \"_stderrErrorHandler\", \"_ignoreErrors\", \"_times\", \"_stdout\", \"_stderr\"]) { Object.defineProperty(console, k, { enumerable: false }); }\n\
         Object.defineProperty(console, Symbol.toStringTag, { value: \"console\", writable: false, enumerable: false, configurable: true });\n\
         const __timers = new Map();\n\
         function __elapsed(ms) { const pad = (n) => String(n).padStart(2, \"0\"); let h = 0, m = 0, sec = 0; if (ms >= 1000) { if (ms >= 60000) { if (ms >= 3600000) { h = Math.floor(ms / 3600000); ms = ms % 3600000; } m = Math.floor(ms / 60000); ms = ms % 60000; } sec = ms / 1000; } if (h !== 0 || m !== 0) { const [s0, ms0] = sec.toFixed(3).split(\".\"); return (h !== 0 ? h + \":\" + pad(m) : m) + \":\" + pad(s0) + \".\" + ms0 + \" (\" + (h !== 0 ? \"h:m\" : \"\") + \"m:ss.mmm)\"; } if (sec !== 0) { return sec.toFixed(3) + \"s\"; } return Number(ms.toFixed(3)) + \"ms\"; }\n",
    );
    js += "var tools = {\n";
    for (server, ts) in by_server(tools, client) {
        let methods: Vec<String> = ts.iter().map(|(tool, t)| format!("{}: (args) => __c({}, args)", prop(tool), serde_json::to_string(&t.name).unwrap())).collect();
        js += &format!("  {}: {{ {} }},\n", prop(server), methods.join(", "));
    }
    js += "  parallel: (calls) => JSON.parse(__call(\"__parallel\", JSON.stringify(calls))).map((r) => __u(r)),\n};\n";
    let mut objects: Vec<(&str, Vec<String>)> = vec![];
    for (obj, m, params, b, args) in BUILTINS {
        if !tools.iter().any(|t| t.name == *b) {
            continue;
        }
        let names: Vec<&str> = params.split(", ").filter(|p| !p.is_empty()).map(|p| p.split(':').next().unwrap().trim_end_matches('?')).collect();
        // Built-ins answer JSON.
        let f = format!("{m}: ({}) => JSON.parse(__c(\"{b}\", {args}))", names.join(", "));
        match objects.iter_mut().find(|(o, _)| o == obj) {
            Some((_, v)) => v.push(f),
            None => objects.push((obj, vec![f])),
        }
    }
    for (obj, fs) in objects {
        js += &format!("var {obj} = {{ {} }};\n", fs.join(", "));
    }
    let clients: Vec<String> = tools.iter().filter(|t| client.contains(&t.name)).map(|t| format!("{}: (args) => __c({}, args)", prop(&t.name), serde_json::to_string(&t.name).unwrap())).collect();
    js += &format!("var client = {{ {} }};\n", clients.join(", "));
    // `Math` is the script's own object (its `random` the logged one, the rest
    // the built-in's): the engine makes its built-ins afresh on each resume,
    // so `Math.random = …` on the built-in would not outlast the first call.
    // `__now` and `__wait` are the engine's clock for timers too (`__wait`:
    // a durable sleep until a time, answered with the time it woke).
    js += "function __now() { return Number(__c(\"__now\", {})); }\n\
           function __wait(until) { return Number(__c(\"__sleep\", { until: until })); }\n\
           function now() { return __now(); }\n\
           function __random() { return Number(__c(\"__random\", {})); }\n\
           function random() { return __random(); }\n\
           const __Math = Math;\n\
           Math = {};\n\
           for (const k of [\"abs\", \"acos\", \"acosh\", \"asin\", \"asinh\", \"atan\", \"atanh\", \"atan2\", \"ceil\", \"cbrt\", \"expm1\", \"clz32\", \"cos\", \"cosh\", \"exp\", \"floor\", \"fround\", \"hypot\", \"imul\", \"log\", \"log1p\", \"log2\", \"log10\", \"max\", \"min\", \"pow\", \"random\", \"round\", \"sign\", \"sin\", \"sinh\", \"sqrt\", \"tan\", \"tanh\", \"trunc\"]) { Object.defineProperty(Math, k, { value: k === \"random\" ? __native({ random() { return random(); } }.random) : __Math[k], writable: true, configurable: true }); }\n\
           for (const k of [\"E\", \"LN10\", \"LN2\", \"LOG10E\", \"LOG2E\", \"PI\", \"SQRT1_2\", \"SQRT2\"]) { Object.defineProperty(Math, k, { value: __Math[k] }); }\n\
           Object.defineProperty(Math, Symbol.toStringTag, { value: \"Math\", configurable: true });\n\
           function sleep(d) { __c(\"__sleep\", { d: d }); }\n\
           function __re(op, pattern, text, extra, flags) { return __c(\"__re\", { op: op, pattern: pattern, text: text, replacement: extra, flags: flags }); }\n\
           var re = {\n\
           \x20 test: (pattern, text, flags) => __re(\"test\", pattern, text, null, flags),\n\
           \x20 match: (pattern, text, flags) => __re(\"match\", pattern, text, null, flags),\n\
           \x20 matchAll: (pattern, text, flags) => __re(\"matchAll\", pattern, text, null, flags),\n\
           \x20 replace: (pattern, text, replacement, flags) => __re(\"replace\", pattern, text, replacement, flags),\n\
           \x20 split: (pattern, text, flags) => __re(\"split\", pattern, text, null, flags),\n\
           };\n";
    js += DATE;
    js += EVENTS;
    js += CONSOLE;
    js += PROCESS;
    js += BUFFER;
    js += MODULES;
    // What stands in for node's built-ins writes as native code (`String(f)`).
    js += "function __nativeAll(x, mode) { if (typeof x === \"function\") { __native(x, mode); } for (const o of typeof x === \"function\" ? [x, x.prototype] : [x]) { if (o === undefined || o === null) { continue; } for (const k of Reflect.ownKeys(o)) { if (k === \"constructor\" || k === \"prototype\") { continue; } const d = Object.getOwnPropertyDescriptor(o, k); if (typeof d.value === \"function\") { __native(d.value); } if (d.get) { __native(d.get); } if (d.set) { __native(d.set); } } } }\n\
           for (const C of [DOMException, Event, CustomEvent, EventTarget, AbortSignal, AbortController, PerformanceEntry, PerformanceMark, PerformanceMeasure, __PerformanceNodeTiming, Performance, PerformanceObserver, PerformanceObserverEntryList, PerformanceResourceTiming, Blob, File, Navigator, __EventEmitter, __UnhandledPromiseRejection]) { __nativeAll(C); }\n\
           __nativeAll(Date, \"function\");\n\
           __nativeAll(Buffer, \"function\");\n\
           __nativeAll(process);\n\
           for (const f of [process.hrtime.bigint, process.memoryUsage.rss]) { __native(f); }\n\
           for (const k of Object.keys(console)) { __native(console[k], \"\"); }\n";
    // The host's globals aren't listed (node's own aren't), but for those
    // node lists.
    js += "for (const k of Object.keys(globalThis)) { if (![\"global\", \"clearImmediate\", \"setImmediate\", \"clearInterval\", \"clearTimeout\", \"setInterval\", \"setTimeout\", \"queueMicrotask\", \"structuredClone\", \"atob\", \"btoa\", \"performance\", \"navigator\", \"crypto\"].includes(k)) { Object.defineProperty(globalThis, k, { enumerable: false }); } }\n";
    js
}

/// `Date`, on the logged clock (`now()`), in UTC.
const DATE: &str = include_str!("scripting_date.js");

/// `EventTarget`, `Event`, `CustomEvent`, `DOMException`, `AbortController`
/// and `AbortSignal`, and `performance`, as node has them.
const EVENTS: &str = include_str!("scripting_events.js");

/// `console.table`, as node writes it.
const CONSOLE: &str = include_str!("scripting_console.js");

/// `process`, a fixed and safe one, as node has it.
const PROCESS: &str = include_str!("scripting_process.js");

/// node's `Buffer`.
const BUFFER: &str = include_str!("scripting_buffer.js");

/// node's modules (`import … from "node:util"`): the registry, the
/// internal modules node's own code runs on, the modules made here.
const MODULES: &str = include_str!("scripting_modules.js");

/// node 22.23.3's own JavaScript of its modules (`scripting_node/`), not
/// in the prelude: the engine compiles one when a script first needs it
/// (`__loadModule(id)`, registered by the driver as the module `id`, its
/// frames' file `node:<id>`). Each is the module's body, its code on node's
/// own lines and columns, so its frames read as node's
/// (`at Object.join (node:path:1354:7)`).
pub const NODE_MODULES: [(&str, &str); 78] = [
    ("internal/validators", include_str!("scripting_node/validators.js")),
    // (0034) What node's `util` loads when first asked for (`MIMEType`, `diff`).
    ("internal/mime", include_str!("scripting_node/mime.js")),
    ("internal/util/diff", include_str!("scripting_node/util_diff.js")),
    ("path", include_str!("scripting_node/path.js")),
    ("internal/deps/minimatch/index", include_str!("scripting_node/minimatch.js")),
    ("querystring", include_str!("scripting_node/querystring.js")),
    ("internal/querystring", include_str!("scripting_node/internal_querystring.js")),
    ("url", include_str!("scripting_node/url.js")),
    ("internal/assert/assertion_error", include_str!("scripting_node/assertion_error.js")),
    ("internal/assert/myers_diff", include_str!("scripting_node/myers_diff.js")),
    ("internal/util/comparisons", include_str!("scripting_node/comparisons.js")),
    ("internal/assert/utils", include_str!("scripting_node/assert_utils.js")),
    ("assert", include_str!("scripting_node/assert.js")),
    ("internal/util/parse_args/parse_args", include_str!("scripting_node/parse_args.js")),
    ("internal/util/parse_args/utils", include_str!("scripting_node/parse_args_utils.js")),
    ("timers/promises", include_str!("scripting_node/timers_promises.js")),
    ("events", include_str!("scripting_node/events.js")),
    ("internal/events/abort_listener", include_str!("scripting_node/abort_listener.js")),
    ("util", include_str!("scripting_node/util.js")),
    // (0033) node:stream, the web streams.
    ("internal/streams/add-abort-signal", include_str!("scripting_node/streams_add_abort_signal.js")),
    ("internal/streams/compose", include_str!("scripting_node/streams_compose.js")),
    ("internal/streams/destroy", include_str!("scripting_node/streams_destroy.js")),
    ("internal/streams/duplexify", include_str!("scripting_node/streams_duplexify.js")),
    ("internal/streams/duplex", include_str!("scripting_node/streams_duplex.js")),
    ("internal/streams/duplexpair", include_str!("scripting_node/streams_duplexpair.js")),
    ("internal/streams/end-of-stream", include_str!("scripting_node/streams_end_of_stream.js")),
    ("internal/streams/from", include_str!("scripting_node/streams_from.js")),
    ("internal/streams/legacy", include_str!("scripting_node/streams_legacy.js")),
    ("internal/streams/operators", include_str!("scripting_node/streams_operators.js")),
    ("internal/streams/passthrough", include_str!("scripting_node/streams_passthrough.js")),
    ("internal/streams/pipeline", include_str!("scripting_node/streams_pipeline.js")),
    ("internal/streams/readable", include_str!("scripting_node/streams_readable.js")),
    ("internal/streams/state", include_str!("scripting_node/streams_state.js")),
    ("internal/streams/transform", include_str!("scripting_node/streams_transform.js")),
    ("internal/streams/utils", include_str!("scripting_node/streams_utils.js")),
    ("internal/streams/writable", include_str!("scripting_node/streams_writable.js")),
    ("internal/webstreams/adapters", include_str!("scripting_node/webstreams_adapters.js")),
    ("internal/webstreams/encoding", include_str!("scripting_node/webstreams_encoding.js")),
    ("internal/webstreams/queuingstrategies", include_str!("scripting_node/webstreams_queuingstrategies.js")),
    ("internal/webstreams/readablestream", include_str!("scripting_node/webstreams_readablestream.js")),
    ("internal/webstreams/transformstream", include_str!("scripting_node/webstreams_transformstream.js")),
    ("internal/webstreams/util", include_str!("scripting_node/webstreams_util.js")),
    ("internal/webstreams/writablestream", include_str!("scripting_node/webstreams_writablestream.js")),
    ("stream", include_str!("scripting_node/stream.js")),
    ("stream/promises", include_str!("scripting_node/stream_promises.js")),
    ("stream/web", include_str!("scripting_node/stream_web.js")),
    ("stream/consumers", include_str!("scripting_node/stream_consumers.js")),
    ("_stream_duplex", include_str!("scripting_node/stream_duplex.js")),
    ("_stream_passthrough", include_str!("scripting_node/stream_passthrough.js")),
    ("_stream_readable", include_str!("scripting_node/stream_readable.js")),
    ("_stream_transform", include_str!("scripting_node/stream_transform.js")),
    ("_stream_writable", include_str!("scripting_node/stream_writable.js")),
    // (0033) node:crypto (on the prelude's binding of it: `scripting_lib/crypto_binding.js`).
    ("crypto", include_str!("scripting_node/crypto.js")),
    ("internal/crypto/util", include_str!("scripting_node/crypto_util.js")),
    ("internal/crypto/hashnames", include_str!("scripting_node/crypto_hashnames.js")),
    ("internal/crypto/keys", include_str!("scripting_node/crypto_keys.js")),
    ("internal/crypto/keygen", include_str!("scripting_node/crypto_keygen.js")),
    ("internal/crypto/cipher", include_str!("scripting_node/crypto_cipher.js")),
    ("internal/crypto/sig", include_str!("scripting_node/crypto_sig.js")),
    ("internal/crypto/diffiehellman", include_str!("scripting_node/crypto_diffiehellman.js")),
    ("internal/crypto/x509", include_str!("scripting_node/crypto_x509.js")),
    ("internal/crypto/hkdf", include_str!("scripting_node/crypto_hkdf.js")),
    ("internal/crypto/pbkdf2", include_str!("scripting_node/crypto_pbkdf2.js")),
    ("internal/crypto/scrypt", include_str!("scripting_node/crypto_scrypt.js")),
    ("internal/crypto/random", include_str!("scripting_node/crypto_random.js")),
    ("internal/crypto/hash", include_str!("scripting_node/crypto_hash.js")),
    ("internal/crypto/mac", include_str!("scripting_node/crypto_mac.js")),
    ("internal/crypto/aes", include_str!("scripting_node/crypto_aes.js")),
    ("internal/crypto/rsa", include_str!("scripting_node/crypto_rsa.js")),
    ("internal/crypto/ec", include_str!("scripting_node/crypto_ec.js")),
    ("internal/crypto/cfrg", include_str!("scripting_node/crypto_cfrg.js")),
    ("internal/crypto/webcrypto", include_str!("scripting_node/crypto_webcrypto.js")),
    ("internal/crypto/webidl", include_str!("scripting_node/crypto_webidl.js")),
    ("internal/crypto/certificate", include_str!("scripting_node/crypto_certificate.js")),
    ("internal/webidl", include_str!("scripting_node/webidl.js")),
    ("internal/streams/lazy_transform", include_str!("scripting_node/streams_lazy_transform.js")),
    // (0035) `process.finalization`.
    ("internal/process/finalization", include_str!("scripting_node/process_finalization.js")),
    // (0033) undici's Headers and FormData (the rest of it left out).
    ("internal/deps/undici/undici", include_str!("scripting_node/undici.js")),
];

/// The prelude's own modules (`scripting_lib/`: `os`, `buffer`'s namespace,
/// messaging, crypto's binding (`internalBinding('crypto')`), …), compiled
/// as [`NODE_MODULES`] are, when first required;
/// their frames are the prelude's (not shown).
pub const SCRIPT_MODULES: [(&str, &str); 10] = [
    ("internal/messaging", include_str!("scripting_lib/messaging.js")),
    ("internal/crypto/binding", include_str!("scripting_lib/crypto_binding.js")),
    ("os", include_str!("scripting_lib/os.js")),
    ("perf_hooks", include_str!("scripting_lib/perf_hooks.js")),
    ("buffer", include_str!("scripting_lib/buffer.js")),
    ("string_decoder", include_str!("scripting_lib/string_decoder.js")),
    ("internal/url", include_str!("scripting_lib/internal_url.js")),
    ("internal/errors/error_source", include_str!("scripting_lib/error_source.js")),
    // (0035) node's figures of itself `process` has (`config`, …).
    ("internal/process/fixed", include_str!("scripting_lib/process_fixed.js")),
    ("internal/process/report", include_str!("scripting_lib/process_report.js")),
];

/// The parameters each of [`NODE_MODULES`] is the body of a function of
/// (node's own wrapper's).
pub const NODE_MODULE_PARAMS: &str = "exports, require, module, process, internalBinding, primordials";

/// Tools a script can call that match a query, best first (at most
/// `max`): each word of it found in a tool's name counts 3, in its
/// parameters' names 2, in its description 1. Tools that match nothing are
/// left out.
pub fn keyword_rank<'a>(tools: &'a [ToolDef], query: &str, max: usize) -> Vec<&'a ToolDef> {
    let words: Vec<String> = query.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(str::to_lowercase).collect();
    let mut scored: Vec<(usize, &ToolDef)> = tools
        .iter()
        .filter(|t| t.name.contains('.') && !t.name.starts_with("scripting."))
        .map(|t| {
            let name = t.name.to_lowercase();
            let params: String = t.parameters.get("properties").and_then(Value::as_object).map(|p| p.keys().cloned().collect::<Vec<_>>().join(" ").to_lowercase()).unwrap_or_default();
            let desc = t.description.to_lowercase();
            let score = words.iter().map(|w| 3 * name.contains(w.as_str()) as usize + 2 * params.contains(w.as_str()) as usize + desc.contains(w.as_str()) as usize).sum();
            (score, t)
        })
        .filter(|(s, _)| *s > 0)
        .collect();
    // Stable: equal scores keep the tools' order.
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().take(max).map(|(_, t)| t).collect()
}

/// The declarations of some tools only (a search's answer).
pub fn declarations_of(tools: &[&ToolDef], client: &[String]) -> String {
    let owned: Vec<ToolDef> = tools.iter().map(|t| (*t).clone()).collect();
    let d = declarations(&owned, client);
    // Just the tools: the part before the built-ins and helpers.
    match d.find("  /** Several calls at once") {
        Some(i) => format!("{}}};\n", &d[..i]),
        None => d,
    }
}

/// How a script's call came out, as the prelude's `__u` reads it: a result
/// the state machine gave the call (its text, and whether it failed).
pub fn host_answer(content: &str, is_error: bool, tool: &str) -> Value {
    // Refusals read the same whoever gave them (see agent.rs).
    for (prefix, by) in [("[denied by user", "user"), ("[denied by hook ", "hook"), ("[result withheld by hook ", "hook")] {
        if let Some(rest) = content.strip_prefix(prefix) {
            let who = if by == "hook" { rest.split(':').next().unwrap_or("hook").trim().to_string() } else { "user".into() };
            let why = rest.split_once(": ").map_or("", |(_, r)| r).trim_end_matches(']');
            return json!({"ok": false, "kind": "denied", "by": who, "error": why, "tool": tool});
        }
    }
    if is_error || content == "[aborted before completion]" {
        let msg = content.strip_prefix("error: ").unwrap_or(content);
        return json!({"ok": false, "kind": "error", "error": msg, "tool": tool});
    }
    json!({"ok": true, "value": content})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(name: &str, params: Value) -> ToolDef {
        ToolDef { name: name.into(), description: format!("Does {name}. More."), parameters: params }
    }

    #[test]
    fn declarations_type_each_tool_by_server() {
        let tools = vec![
            t("web.search", json!({"type":"object","properties":{"q":{"type":"string"},"limit":{"type":"integer"},"_reason":{"type":"string"}},"required":["q"]})),
            t("web.fetch", json!({"type":"object","properties":{"url":{"type":"string"},"mode":{"enum":["text","html"]}},"required":["url"]})),
            t("my-db.get-row", json!({"type":"object","properties":{"ids":{"type":"array","items":{"type":["string","number"]}}}})),
            t("ask", json!({"type":"object","properties":{"question":{"type":"string"}},"required":["question"]})),
            t("spawn_agent", json!({})),
            t(RUN, json!({})),
        ];
        let d = declarations(&tools, &["ask".into()]);
        assert!(d.contains("  web: {\n"), "{d}");
        assert!(d.contains("search(args: { q: string; limit?: number }): Promise<string>;"), "{d}");
        assert!(d.contains("fetch(args: { url: string; mode?: \"text\" | \"html\" }): Promise<string>;"), "{d}");
        assert!(d.contains("\"my-db\": {") && d.contains("\"get-row\"(args: { ids?: (string | number)[] })"), "{d}");
        assert!(d.contains("declare const client: {") && d.contains("ask(args: { question: string })"), "{d}");
        assert!(d.contains("declare const agent: {") && d.contains("spawn(type: string, prompt: string)"), "{d}");
        assert!(!d.contains("send("), "only the built-ins it has: {d}");
        assert!(!d.contains("scripting"), "{d}");
    }

    #[test]
    fn refusals_and_errors_are_told_apart() {
        assert_eq!(host_answer("[denied by hook no-push: force pushes are off]", false, "shell.run"), json!({"ok": false, "kind": "denied", "by": "no-push", "error": "force pushes are off", "tool": "shell.run"}));
        assert_eq!(host_answer("[denied by user: not now]", false, "x")["by"], "user");
        assert_eq!(host_answer("error: boom", true, "x"), json!({"ok": false, "kind": "error", "error": "boom", "tool": "x"}));
        assert_eq!(host_answer("[aborted before completion]", false, "x")["kind"], "error");
        assert_eq!(host_answer("{\"a\":1}", false, "x"), json!({"ok": true, "value": "{\"a\":1}"}));
    }

    #[test]
    fn search_ranks_by_where_the_words_are() {
        let tools = vec![
            ToolDef { name: "web.fetch".into(), description: "Fetch a page by url.".into(), parameters: json!({"properties":{"url":{}}}) },
            ToolDef { name: "web.search".into(), description: "Search the web for pages.".into(), parameters: json!({"properties":{"q":{}}}) },
            ToolDef { name: "mail.send".into(), description: "Send mail.".into(), parameters: json!({"properties":{"to":{}}}) },
            ToolDef { name: RUN.into(), description: "search everything".into(), parameters: json!({}) },
        ];
        let names: Vec<&str> = keyword_rank(&tools, "search page", 10).iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["web.search", "web.fetch"]);
        assert!(keyword_rank(&tools, "zzz", 10).is_empty());
        let d = declarations_of(&keyword_rank(&tools, "url", 10), &[]);
        assert!(d.contains("fetch(args:") && !d.contains("search(") && !d.contains("parallel"), "{d}");
    }

    #[test]
    fn guides_are_served_by_name() {
        let tools = vec![t("web.search", json!({"type":"object"}))];
        for (name, _) in GUIDES {
            assert!(guide(name, &tools, &[]).is_some(), "{name}");
        }
        assert!(guide("tools", &tools, &[]).unwrap().contains("search(args: Record<string, unknown>)"));
        assert!(guide("nope", &tools, &[]).is_none());
    }
}
