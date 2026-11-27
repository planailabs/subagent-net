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

Each patch builds and passes the tests that exist at it
(`tests/subnet_patches.rs` grows with them).

```sh
scripts/zapcode check    # the tree is upstream + these patches
scripts/zapcode edit     # target/zapcode-src: the patches as commits; change and commit there
scripts/zapcode export   # the commits become these patches again; the tree is regenerated
```
