# weave-node 2.0: the child-process binding

A kernel crate built as an executable speaks the contract over its
standard input and output. The host starts it, reads its hello, and from
then on sends requests and reads replies one at a time; a reload or a
crash restarts it.

1.3 is 1.2 plus **named/typed displays, streams, pulses, and lifecycle hooks**:
`display(name, value)`, labeled `progress(done, message)`, `stream(port, value)`,
`pulse(port)`, and `Hooks` (`facts`, `structure`, `on_action`, `on_finished`).
The Python worker (`weave_node.worker`) and Rust `weave-node` SDK speak it.

## Frames

Every message, either way, is one frame:

    u32 little-endian   length of the header
    header              a UTF-8 JSON object with an "op"
    u64 little-endian   length of the payload
    payload             bytes (array elements sent inline), often empty

## Values

A value in a header is a one-key object:

    {"none": null}  {"bool": true}  {"int": 3}  {"float": 0.5}
    {"float": "nan" | "inf" | "-inf"}
    {"text": "..."}  {"json": "<JSON text>"}
    {"array": {"dtype": "float64", "shape": [2, 3], ...where}}

An array's elements are row-major, little-endian, booleans one byte each,
complex numbers (real, imaginary) pairs: Arrow's values buffer. Where they
are is one of:

    "offset": n, "len": n   in this frame's payload (arrays under 4096 bytes)
    "shm": "<path>", "len": n   in a shared-memory file the sender wrote
                            (/dev/shm on Linux, the temporary directory
                            elsewhere). The receiver maps it and unlinks it;
                            the mapping keeps the memory.

Array values in `display`, `stream`, `facts`, `on_action`, `on_finished`, and
`hook_result` use the exact same inline-payload / `shm` wire transport. Mixed-column
tables travel as `{"json": "<JSON text>"}` (`{"columns": [...], "rows": [...]}`).

Null rows are not carried; an array with nulls is refused by the sender.

## Messages

    child -> host  {"op": "hello", "revision": "weave-node 2.0", "pid": n}
                   first, always; the host binds it when it is the
                   revision the component names or a newer minor of it
                   (a minor only adds), else stops it

    host -> child  {"op": "describe"}
    child -> host  {"op": "declarations", "declarations": [...]}
                   weave-declaration-2 objects

    host -> child  {"op": "threads", "threads": n}
                   the thread allowance; no reply

    host -> child  {"op": "compute", "kind": k, "inputs": [[name, value], ...],
                    "params": {...}, "state": "<text>" | null}
    child -> host  any number of {"op": "status", "text": t},
                   {"op": "progress", "done": f}, {"op": "set_state", "state": s},
                   {"op": "display", "name": n, "value": <value>},
                   {"op": "progress", "done": f, "message": m},
                   {"op": "stream", "port": p, "value": <value>},
                   {"op": "pulse", "port": p};
                   then {"op": "result", "outputs": [[name, value], ...]}
                   or {"op": "error", "message": m}
    host -> child  {"op": "cancel"} at any time during a compute: the
                   kernel's cancelled() is true from then on

    host -> child  {"op": "migrate", "kind": k, "from": n, "state": s}
    child -> host  {"op": "migrated", "state": s} or {"op": "error", "message": m}

    host -> child  {"op": "compute", ..., "instance": n}           (1.2)
                   for a resident kind only, and only to a child that
                   said hello with 1.2 or later. n is the node's number,
                   the same for its every compute. The child runs it on
                   the instance it keeps under n, building it on the first
                   compute (from "state", as for any compute). On a later
                   compute it restores "state" only when that differs from
                   the state the instance last had (restored, or reported
                   with set_state): the host's state wins. The host sends
                   every compute of n to the same child.

    host -> child  {"op": "release", "instance": n}                (1.2)
                   node n is gone: the child drops its instance, running
                   its cleanup; no reply

    host -> child  {"op": "facts", "kind": k, "values": [[name, value], ...],
                    "state": "<text>" | null}                       (1.3)
    child -> host  {"op": "facts_result", "facts": {...}}
                   or {"op": "error", "message": m}

    host -> child  {"op": "structure", "kind": k, "facts": {...},
                    "state": "<text>" | null}                       (1.3)
    child -> host  {"op": "structure_result",
                    "structure": {"inputs": [...], "outputs": [...], "controls": [...]}}
                   or {"op": "error", "message": m}

    host -> child  {"op": "on_action", "kind": k, "instance": n | null,
                    "action": a, "params": {...},
                    "cached": [[name, value], ...], "state": "<text>" | null} (1.3)
    child -> host  {"op": "hook_result", "effects": [...], "state": s | null}
                   or {"op": "error", "message": m}

    host -> child  {"op": "on_finished", "kind": k, "instance": n | null,
                    "params": {...}, "cached": [[name, value], ...],
                    "state": "<text>" | null}                       (1.3)
    child -> host  {"op": "hook_result", "effects": [...], "state": s | null}
                   or {"op": "error", "message": m}

    host -> child  {"op": "bye"}: the child exits (1.2: dropping every
                   instance it keeps, as release does)

The host starts the child with WEAVE_NODE_THREADS set to its allowance as
well. Anything the child writes to standard error is its log. If the child
exits during a compute, that compute fails with the exit status, and the
next one starts a new child. A child that dies loses its instances; the
next compute of each of them builds it anew from the state.

Weave gives each resident node a child of its own (so a heavy runtime
stays in one process, and the node's computes never queue behind
another's); the contract does not require it.

## Detached computes

Each detachable `compute` has an integer `instance` and
`"can_detach":true` in its header. A compute without a live result
channel uses the ordinary terminal result. The child responds with
`{"op":"detached","instance":n}` in place of
the ordinary terminal response. The host can issue another ordinary
request after receiving this frame. Only one detached run can be
active for an instance at a time.

After detaching, the child tags its `display`, `stream`, `progress`
and `pulse` frames with `"instance":n`. The remaining fields and
payload follow 1.3. The host coalesces text per node to at most 30 flushes
per second, preserving each text target's bytes and order. The host
applies queued pulses with a successful completion. The child ends the
run with one of these frames:

    {"op":"finished","instance":n,"outputs":[[name,value],...]}
    {"op":"finished","instance":n,"error":{"code":"interrupted","message":"..."}}

`error` carries a string code and message. A successful frame uses
the ordinary result value encoding. If the process dies, the host
finishes each of its outstanding detached instances with
`interrupted`. After a terminal result the child sends no more
live frames for that run.

`{"op":"cancel","instance":n}` from the host requests cancellation
of that instance's active compute or detached run. Cancellation is
cooperative and a detached run still answers with `finished`. An
untagged `cancel` retains its 1.3 meaning for the ordinary request.

## Plugin namespaces

The host sends calls to the child that owns the requested namespace:

    {"op":"rpc","id":k,"method":"namespace.name","params":...}
    {"op":"rpc_cancel","id":k}

The child answers with one of:

    {"op":"rpc_result","id":k,"result":...}
    {"op":"rpc_result","id":k,"error":{"code":-32000,"message":"...","data":...}}

IDs are unsigned integers, unique among outstanding calls in this
direction on the connection. The host sends `rpc_cancel` when a caller
cancels or the deadline expires. Replies can arrive in any order.
The host discards replies for calls that have already ended. A child
must keep accepting frames while a call is running. RPC frames carry
JSON data in the header and have an empty payload.

## Child control requests

A child with a granted `control` capability sends:

    {"op":"control","id":k,"request":{"jsonrpc":"2.0","id":j,"method":"graph.describe","params":{}}}

The host sends:

    {"op":"control_result","id":k,"response":{"jsonrpc":"2.0","id":j,"result":...}}
    {"op":"control_result","id":k,"response":{"jsonrpc":"2.0","id":j,"error":...}}

The outer unsigned integer id is independent of host-to-child RPC ids.
The inner request and response follow weave-control JSON-RPC. An edit
uses the control method's ordinary undo semantics. The host checks the
granted scopes before dispatch. A request to another plugin additionally
requires the namespace to appear in the caller's manifest `calls` list.
A child may cancel its forwarded call with
`{"op":"control_cancel","id":k}`. The host forwards cancellation to
the target using `rpc_cancel`.

The ordinary `events.subscribe` and `events.unsubscribe` methods
control document events for this pipe. The host wraps each JSON-RPC
event notification in `{"op":"control_event","event":...}`. A
subscription ends when the connection closes. All control frames have
an empty payload.
