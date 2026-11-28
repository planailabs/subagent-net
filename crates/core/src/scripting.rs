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
`Denied` (`e.message`, `e.by`). Uncaught, the run fails with that error.
- Each call is judged as if you made it: hooks see it, `approve` asks a person. A call that waits (an \
approval, a client's answer, a child) makes the run wait; nothing is lost meanwhile.
- `now()` is the time (unix ms), `random()` a number in [0, 1), `sleep(\"10m\")` waits (durably).
- Read scripting.get_skill(\"language\"): it's a subset of TypeScript, and regular expressions are `re.*`.";

const DURABILITY: &str = "\
# What a run survives

A run is part of your log: each call it makes, and each result, is logged like a call of yours. So a run \
goes on after anything that stops you:

- **Waits:** a call waiting for an approval, a client's answer (`client.*`) or children (`agent.wait`) \
makes the run wait; you need no node meanwhile. `sleep(\"2h\")` too: the hub wakes the run when it's time.
- **Pauses:** a quick or safe pause lets running calls finish and starts no new one; the run stops at its \
next call and goes on when you're resumed. A hard pause aborts running calls: they throw `ToolError` \
when the run goes on, unless they're safe to run again.
- **Restarts:** after a crash or a move to another node, the run is rebuilt from its log (the code runs \
again and gets each logged result back, without calling again) and goes on from where it was.
- So keep a script deterministic: the time is `now()` and randomness `random()` (both logged); \
`Date` and `Math.random` aren't there.
- Limits: a run may make a limited number of calls (`max_calls`), and compute only so long between two \
calls; past a limit it fails.";

const LANGUAGE: &str = "\
# The language

Scripts are TypeScript, run by a small interpreter (types are stripped, not checked).

There: `let`/`const` (block-scoped, as are functions declared in a block; assigning a `const`, a class's name inside it \
or a named function expression's own name is a `TypeError`), functions (also nested), \
arrow functions, closures, classes with `extends`, `super(…)`, `super.method()`, `super.x = v` and `instanceof`, fields \
(`x = 1;`, `static y = 2;`, computed, private `#x` fields and methods, `#x in o`), `static { }` blocks, TypeScript's \
parameter properties (`constructor(private name: string)`) and enums, getters and \
setters (in classes and object literals, symbol-keyed too; they may call tools), `async`/`await`, generators, `async` generators \
(`async function*`, `for await`, `next()` giving a promise; they may await pending promises and call tools), \
`Symbol.asyncIterator` (an object with `[Symbol.asyncIterator]()` works in `for await`, which falls back to `Symbol.iterator`), \
`&&=`/`||=`/`??=`, destructuring (nested, with defaults, computed keys and `...rest`; also assigning to existing names and members: `[a, b] = [b, a]`, `({ x, y: o.y } = p)`, `for ([k, v] of …)`, \
in JavaScript's order), spread (in arrays, objects and calls), optional \
chaining, `??`, `Set`, `Map` (their and arrays' `keys()`/`values()`/`entries()` are iterators), `Object.fromEntries`, \
`Array.fromAsync` (async and sync iterables and array-likes, each item and `mapFn` result awaited), \
`Object.create`, `Object.getPrototypeOf`/`setPrototypeOf` and `__proto__`, \
template literals, `try`/`catch`/`finally`, `throw`, `for`/`for…of`/`for…in`/`while`/`do`/`switch`, `delete`, the common \
String, Array, Object, Math and JSON methods (`findLast`, `toSorted`, `with`, `localeCompare`, `Object.hasOwn`, \
`JSON.stringify(v, null, 2)` and `toJSON` too), numbers' `toFixed`, `toPrecision`, `toString(radix)` and \
`toLocaleString`, `parseInt`, `parseFloat`, `Number`, `String`, `Boolean`, \
`isNaN`, `isFinite`, `encodeURIComponent`/`decodeURIComponent`, `console.log`, `Error`, `TypeError`, `ReferenceError`, `SyntaxError`, `RangeError` and `URIError` \
(`new`, `extends Error` with `super(message)`, `name`/`message`/`cause`; what the interpreter throws, \
like reading a property of `null` or a name declared nowhere, is caught as one of them), `Object.prototype` \
(`hasOwnProperty`, `isPrototypeOf`, `propertyIsEnumerable`, `toString`, `valueOf`) and `Array.prototype`, \
`f.call`/`f.apply`/`f.bind`, `constructor` (an instance's class, `Object`, `Array`, …), `Symbol.iterator` (an object \
with `[Symbol.iterator]()` returning `{ next() }`, or a generator, works in `for…of`, spread, destructuring, `Array.from`, \
`new Set`/`new Map`; leaving a `for…of` early calls its `return()`, so a generator's `finally` runs), an object's own \
`toString`/`valueOf`/`[Symbol.toPrimitive]` in `String(x)`, template literals, `+` and the like, an error's `stack`, \
labelled `break`/`continue` (`outer: for (…)`), promises (`new Promise((resolve, reject) => …)`, `Promise.reject`, \
`Promise.all`/`allSettled`/`race`; `.then`/`.catch`/`.finally` callbacks and the code after an `await` run as microtasks, after \
the synchronous code, in order, as in JavaScript; a pending promise can be awaited, and resolving it later, from anywhere, \
resumes what waits; a thenable is adopted, a promise too in as many turns as in JavaScript; a callback or an `async` function that throws rejects its promise, which `.catch` \
or `await` in a `try` catches, and one nothing handles by the end fails the run, as does waiting for a promise nothing can \
settle any more), `Function` (`f instanceof Function`, `Function.prototype`; not \
`new Function(src)`), `Symbol('desc')` (unique property keys, copied by `{ ...o }`, `Object.assign` and object rest, \
not in `Object.keys` or JSON; `Object.getOwnPropertySymbols`), `Symbol.toStringTag`, and destructuring that \
stops early and `yield*` call an iterator's `return()`. The interpreter's common `TypeError`s are worded as node's.

`Date` is there, in UTC, on the logged clock (`now()`, unix ms); `Math.random()` is `random()`, logged.

Not there: `var`, `import`/`require`, `eval`, timers (use `sleep`), `WeakMap`, decorators, tagged templates \
(``tag`…` ``, `String.raw`), `BigInt`, `Intl`, `structuredClone`, `Object.groupBy`, `Promise.any`, \
`Object.defineProperty`, and \
**regular expressions**: a regex literal is an error. Use

- `re.test(pattern, text, flags?)` → boolean
- `re.match(pattern, text, flags?)` → the first match's groups (`[whole, …groups]`) or `null`
- `re.matchAll(pattern, text, flags?)` → every match's groups
- `re.replace(pattern, text, replacement, flags?)` → text with every match replaced (`$1` refers to a group)
- `re.split(pattern, text, flags?)` → the parts

(`flags`: `i` for case-insensitive, `m`, `s`.) `Promise.all` works, but runs tool calls one after the \
other: use `tools.parallel` for calls at once. A tool call may be made anywhere, also in a plain callback \
(`xs.map((x) => tools.a.b(x))`: there it gives its result, not a promise), a `.then` callback, a getter, \
setter, `toString()` or `next()`, and a generator's body.\n\
\
Known limits: the built-in prototypes and error classes can't be changed (`Array.prototype.x = …` is a \
`TypeError`); an `async` callback gives a promise, as in JavaScript (`await Promise.all(xs.map(async (x) => …))`); \
`JSON.stringify(err)` is `{}` (its `message` isn't enumerable, as in JavaScript; \
`console.log(err)` prints `Name: message`); `Object.create`'s descriptors keep `value`, `get`, `set` and `enumerable`, \
not `writable`; string indices count characters (code points), so they differ from JavaScript's past the first \
Unicode plane (emoji); `localeCompare` is close to, not exactly, ICU's order, and `toLocaleString` writes `en-US` \
numbers whatever the locale (no currency style); `JSON.stringify`'s replacer is ignored; a deleted array element \
is `undefined`, not a hole; a class's private names belong to its source, not to each time it is made.";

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
        "class ToolError extends Error { constructor(message, tool) { super(message); this.name = \"ToolError\"; this.tool = tool; } }\n\
         class Denied extends Error { constructor(message, by) { super(message); this.name = \"Denied\"; this.by = by; } }\n\
         function __u(r) { if (r.ok) { return r.value; } if (r.kind === \"denied\") { throw new Denied(r.error, r.by); } throw new ToolError(r.error, r.tool); }\n\
         function __c(name, args) { return __u(JSON.parse(__call(name, JSON.stringify(args === undefined ? {} : args)))); }\n\
         const __logs = [];\n\
         function __line(xs) { return xs.map((x) => { if (typeof x === \"string\") { return x; } if (x instanceof Error) { return String(x); } const j = JSON.stringify(x); return j === undefined ? String(x) : j; }).join(\" \"); }\n\
         const console = { log: (...xs) => { __logs.push(__line(xs)); }, info: (...xs) => { __logs.push(__line(xs)); }, warn: (...xs) => { __logs.push(__line(xs)); }, error: (...xs) => { __logs.push(__line(xs)); } };\n",
    );
    js += "const tools = {\n";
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
        js += &format!("const {obj} = {{ {} }};\n", fs.join(", "));
    }
    let clients: Vec<String> = tools.iter().filter(|t| client.contains(&t.name)).map(|t| format!("{}: (args) => __c({}, args)", prop(&t.name), serde_json::to_string(&t.name).unwrap())).collect();
    js += &format!("const client = {{ {} }};\n", clients.join(", "));
    // `Math` is the script's own object (its `random` the logged one, the rest
    // the built-in's): the engine makes its built-ins afresh on each resume,
    // so `Math.random = …` on the built-in would not outlast the first call.
    js += "function now() { return Number(__c(\"__now\", {})); }\n\
           function random() { return Number(__c(\"__random\", {})); }\n\
           const __Math = Math;\n\
           Math = { ...__Math, random: () => random() };\n\
           for (const k of [\"abs\", \"floor\", \"ceil\", \"round\", \"trunc\", \"sqrt\", \"cbrt\", \"pow\", \"log\", \"log2\", \"log10\", \"exp\", \"sin\", \"cos\", \"tan\", \"asin\", \"acos\", \"atan\", \"atan2\", \"max\", \"min\", \"sign\", \"hypot\", \"log1p\", \"expm1\", \"sinh\", \"cosh\", \"tanh\", \"asinh\", \"acosh\", \"atanh\", \"fround\", \"clz32\", \"imul\"]) { Math[k] = (...a) => __Math[k](...a); }\n\
           function sleep(d) { __c(\"__sleep\", { d: d }); }\n\
           function __re(op, pattern, text, extra, flags) { return __c(\"__re\", { op: op, pattern: pattern, text: text, replacement: extra, flags: flags }); }\n\
           const re = {\n\
           \x20 test: (pattern, text, flags) => __re(\"test\", pattern, text, null, flags),\n\
           \x20 match: (pattern, text, flags) => __re(\"match\", pattern, text, null, flags),\n\
           \x20 matchAll: (pattern, text, flags) => __re(\"matchAll\", pattern, text, null, flags),\n\
           \x20 replace: (pattern, text, replacement, flags) => __re(\"replace\", pattern, text, replacement, flags),\n\
           \x20 split: (pattern, text, flags) => __re(\"split\", pattern, text, null, flags),\n\
           };\n";
    js += DATE;
    js
}

/// `Date`, on the logged clock (`now()`), in UTC.
const DATE: &str = include_str!("scripting_date.js");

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
