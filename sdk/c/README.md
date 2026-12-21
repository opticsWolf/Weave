# Weave's C and C++ SDK

A native library is the shortest path from existing C or C++ code to Weave
nodes: it exports a handful of functions with C linkage, Weave `dlopen`s it into
its own process and calls them. No runtime, no build step of ours, no
serialisation beyond the values on the ports.

The contract is **`weave-node 2.0`**, and `include/weave_node.h` is that
contract's header. It is a copy, byte for byte, of
[`crates/weave-contracts/contracts/weave-node/2.0/weave_node.h`](../../crates/weave-contracts/contracts/weave-node/2.0/weave_node.h)
and `cargo test -p weave-contracts` fails if the two ever differ: never edit the
copy, edit the contract (which means a new revision) and copy it again.

```text
include/weave_node.h        the ABI, copied from the contract
examples/gain/src/gain.c    one node kind: y = x * k
examples/gain/CMakeLists.txt  builds bin/weave-gain on Windows, Linux, macOS
examples/gain/weave-plugin.toml  the plugin set that names it
```

```bash
weave-dev scaffold c my-set        # a set to start from (cpp for C++)
```

## What a library exports

`weave_node.h` declares these; a library that leaves one out is refused at
`weave_node_revision`, which must answer `"weave-node 2.0"`,

| Function | What it is |
|---|---|
| `weave_node_revision` | the revision the library was built against; the host binds that one or refuses it |
| `weave_node_declarations` | every kind's `weave-declaration-2` object, as a JSON list in `out->text` |
| `weave_node_compute` | 1.1's evaluation: inputs, params JSON, state, host callbacks → outputs or a failure |
| `weave_node_compute_13` | 1.3's resident evaluation, with `WeaveHost13` (display, labeled progress, stream, pulse) |
| `weave_node_migrate` | bring state saved under an older state api forward |
| `weave_node_set_threads` | the thread allowance, called once after loading |
| `weave_node_release` | free what a call returned |
| `weave_node_facts`, `weave_node_structure` | 1.3's dynamic-shape hooks (JSON in, JSON out) |
| `weave_node_on_action`, `weave_node_on_finished` | 1.3's action and finish hooks (`{"effects": [...], "state": ...}`) |
| `weave_node_release_instance` | 1.3's drop of a resident instance |

Five rules keep two builds made by different compilers interoperable, all of
them in the header's first comment:

1. **No language types cross.** Values are `WeaveValue`; arrays are the [Arrow C
   Data Interface](https://arrow.apache.org/docs/format/CDataInterface.html)
   structs; text is UTF-8 bytes with a length, not NUL-terminated.
2. **Memory is freed by the side that allocated it.** The host frees what it
   passed in after the call returns; the library frees a `WeaveResult` in
   `weave_node_release` (that is what `owner` is for). An Arrow struct is
   released by whoever holds it last, through its own callback.
3. **Nothing unwinds out of a call.** A failure is `ok == 0` and the message in
   `text`, never an exception across the boundary.
4. **The host never unloads a library**, so a library may keep threads and
   thread-locals between calls.
5. **The revision is named by the library**, in `weave_node_revision`, and the
   component's manifest says the same thing (`contract = "weave-node 2.0"`).

Calls come from any host thread, one compute per thread at a time, several at
once: a kernel must be thread-safe, or must not be shared.

## Building

### CMake (the example's way)

```bash
cd examples/gain
cmake -S . -B build
cmake --build build --config Release
```

That writes `bin/weave-gain` — one name on all three platforms, because Weave
opens whatever path the manifest gives it and `weave-plugin.toml` here names
`bin/weave-gain`. [CMakeLists.txt](examples/gain/CMakeLists.txt) sets it up:
the header from `../../include`, `C_VISIBILITY_PRESET hidden` so only the
`WEAVE_EXPORT` symbols are visible, and the output folder flattened for
multi-config generators (Visual Studio would otherwise write `bin/Release/`).

Add your own sources to the same `add_library(...)` call. C++ works unchanged —
`weave_node.h` wraps its declarations in `extern "C"` — but build it as C++ by
switching `project(... LANGUAGES C CXX)` and renaming the source to `.cpp`.

Keep the sources under `src/`, which is where `weave-dev check` lints them
(`WL541` and the rest) and where `weave-dev build` compiles them: it finds
MSVC's `cl` through the registry on Windows and `$CC` or `cc` elsewhere, and
writes the library the manifest names. This example names `bin/weave-gain` and
CMake writes exactly that, so build it one way or the other, not both.

### By hand

Windows, MSVC (a Developer Command Prompt, `cl` on `PATH`):

```bat
cl /nologo /LD /W4 /utf-8 /I include src\gain.c /Fe:bin\weave-gain
```

MSVC exports nothing by default. The example marks each function
`__declspec(dllexport)`; the alternative is `/EXPORT:weave_node_compute` (and
one per function, which is what `weave-dev build` passes) or a `.def` file.

Linux, gcc or clang:

```bash
cc -shared -fPIC -fvisibility=hidden -O2 -I ../../include src/gain.c -o bin/weave-gain
```

macOS, clang:

```bash
clang -shared -fvisibility=hidden -O2 -I ../../include src/gain.c -o bin/weave-gain
```

An `undefined symbol` — `undefined reference to weave_node_release` — means the
source is not implementing a function the header declares.

## Testing it

```bash
weave-dev check .        # the manifest, the declaration and the source
weave-dev conform .      # runs the declaration's examples in the harness
weave-dev prove . --against <other-set>   # hold it to another implementation
```

`check` reads the source for the rules a native library breaks most often, and
`WL541` is the one to remember: **never write to standard output.** A library
runs inside Weave, and Weave's own standard output is the control API's when it
serves over stdio. `printf` and `std::cout` are errors; `fprintf(stderr, ...)`
is the log, and `host->status` is how text reaches a node.

Loading in the app: put the set's folder where `weave-dev serve .` or the app's
plugin settings point, and a build with `--features plugins` picks it up. A
missing library, a wrong revision and a failed declaration read are all reported
with the path and the reason.

## Common mistakes

| Symptom | Cause |
|---|---|
| `weave_node_revision` not found | the symbols are hidden: build with `-fvisibility=hidden` **and** mark exports, or add `/EXPORT` on Windows |
| the host says the revision is wrong | `WEAVE_NODE_REVISION` from a different header — rebuild against `sdk/c/include/weave_node.h` |
| a crash after `compute` returns | the library freed what the host now owns, or kept a pointer to an input |
| output ports read as text on one side only | `WeaveBytes` is not NUL-terminated: a `strlen` on it reads past the end |
| arrays are refused | null rows do not cross: an Arrow array with `null_count > 0` is refused by the host |

## Licence

AGPL-3.0-only. See the repository's `LICENSE`.
