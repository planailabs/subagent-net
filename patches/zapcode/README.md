# zapcode patches

`vendor/zapcode-core` is [zapcode](https://github.com/TheUncharted/zapcode)'s
`crates/zapcode-core` at the revision in `scripts/zapcode` (`REV`), with these
patches applied in order. The patches are the source; the tree is generated.

| patch | what |
|---|---|
| 0001 | James Tippett's `harden/sandbox-untrusted-code` (github.com/jtippett/zapcode; upstream PRs #53, #54, #55, #57 and more), merged onto upstream `develop` |
| 0002 | a standalone crate: its own manifest and license, no benches or examples |
| 0003 | a method call's receiver survives its arguments (and a suspension in them) |
| 0004 | `catch` gets the thrown value, not its text |
| 0005 | `super()` and `instanceof` follow the real class chain |
| 0006 | `JSON.stringify` as JavaScript has it; the VM's own keys hidden |
| 0007 | functions and classes declared inside functions work |
| 0008 | arrays and objects are references (aliases, arguments and `this` share them; `===` is identity); snapshots keep the sharing and cycles; every walk of a value copes with sharing and cycles |
| 0009 | closures capture variables, not copies (cells shared with the declaring frame, kept by snapshots; each loop iteration's `let`/`const` its own; globals read live); a script's own bindings shadow built-ins everywhere; `max_allocations` counts allocations, not pushes; destructuring in `for … of`, nested patterns and parameter defaults; `null`/`undefined` join as `""` |
| 0010 | `let`/`const`/classes scoped to their block (new bindings per entry, closures keep theirs; block functions hoisted in their block, named in the function's scope); `Set` and `Map` (SameValueZero keys, insertion order, references kept by snapshots, cycle-safe in every walk); spread in a call's arguments; nested object patterns and `...rest`; `Object.fromEntries`; `Array.from` maps |
| 0011 | `??` leaves one value on the stack, so it works inside expressions |
| 0012 | a constructor's frame is marked as one (snapshots keep it): only it gives back its `this`, and only `super(…)` passes that down; a method called in a constructor no longer becomes the instance, and a method that returns nothing returns `undefined`, not its receiver |
| 0013 | a function declared in a block is the block's, as in strict mode: hoisted to the top of its block, gone after it (or the outer binding again); top-level declarations stay function-scoped |
| 0014 | arrows take `this` from where they were made (a function called bare has none); methods live on the class's prototype, found along a prototype chain (parents' methods and statics too), so instances own only their fields; `instanceof` follows that chain by identity, `new F() instanceof F` included |
| 0015 | an object's prototype, a class's links, the built-ins' and promises' marks live outside its properties, so every key (`__proto__` too, parsed or written) is an ordinary property; `super.method()` and `super.x` (statics too); `o[k]()`, `o?.m()`, `o?.[k]()` pass their receiver (a nullish base skips the call), a plain call has none; functions are references (`===`, `Set`/`Map` keys and `includes` by identity, properties shared, kept by snapshots); getters and setters in classes and object literals; statics and prototype methods not enumerable; computed keys in object literals |
| 0016 | `__proto__` is JavaScript's accessor (reads and sets the prototype, a cycle is a TypeError; `{ __proto__: p }` sets it), while a parsed, computed or host-given `"__proto__"` stays data; `Object.create`, `Object.getPrototypeOf`, `Object.setPrototypeOf`; getters and setters run as calls of the loop, so they may suspend, also while properties are listed (`JSON.stringify`, spread, `Object.values`/`entries`/`assign`, object rest: tasks a snapshot keeps); `typeof` a class is `"function"`, `JSON.stringify` leaves classes out (and gives `undefined` for what it leaves out), a class called without `new` is a TypeError, `super.x = v` assigns on `this`; `let`/`const`/classes are dead before their declaration (`ReferenceError`), kept by snapshots; `keys()`/`values()`/`entries()` of Sets, Maps and arrays are live iterators with `next()` |
| 0017 | the VM's own errors are built-in `Error`s (`TypeError`, `ReferenceError` (a name declared nowhere too; `typeof` of one is still `"undefined"`), `SyntaxError`, `RangeError`) when caught, with `name`, `message`, `instanceof`, `String(e)`; `new Error(m)`, `extends Error` and `super(m)`; limits stay uncatchable; plain objects inherit from `Object.prototype` (`hasOwnProperty`, `isPrototypeOf`, `propertyIsEnumerable`, `toString`, `valueOf`), arrays from `Array.prototype`, classes' prototypes from `Object.prototype`, `Object.create(null)` from nothing (the built-in prototypes and error classes are known by name, not kept: they can't be changed); `f.call`/`f.apply`, the global functions and `Number`'s statics as values; `Symbol.iterator`: objects with `[Symbol.iterator]()` (computed and generator class methods too) and generators in `for … of`, spread, array patterns, `Array.from`, `new Set`/`new Map`, each `next()` a call of the loop (so it may suspend), the built-in iterators iterable; `yield*`; generators survive a suspension; array methods' (and Sets' and Maps' `forEach`) plain callbacks run as calls of the loop, so they may make tool calls; `for … of` no longer leaves a stack slot behind per iteration |
| 0018 | a generator's body runs as a frame of the loop (its frame holds it; `yield` and return give `{ value, done }`), so it may make a tool call wherever it is iterated (`for … of`, spread, destructuring, `Array.from`, `next()`), async generators too; `next()`/`return()`/`throw()`; `.then`/`.catch`/`.finally` callbacks run as calls of the loop; `String(x)`, `Number(x)`, template literals, the operators and `console.log` call an object's own (or its class's) `[Symbol.toPrimitive]`/`valueOf`/`toString` as JavaScript orders them (a call of the loop: it may suspend); prototypes have a non-enumerable `constructor` (an instance's class; `Object`, `Array`, … for the built-ins); `bind` (its `this` and arguments, with `new` and `instanceof`, flat when bound again); `finally` runs however its `try` is left (a throw, which a `try` without `catch` no longer swallows, `return`, `break`, `continue`, a generator's `return()` at a `yield` inside); leaving `for … of` early (`break`, `return`, a throw) calls the iterator's `return()` (a generator's `finally` runs); errors' non-enumerable `stack` (`Name: message`, then `    at name` for up to ten frames) |

Each patch builds and passes the tests that exist at it
(`tests/subnet_patches.rs` grows with them).

```sh
scripts/zapcode check    # the tree is upstream + these patches
scripts/zapcode edit     # target/zapcode-src: the patches as commits; change and commit there
scripts/zapcode export   # the commits become these patches again; the tree is regenerated
```
