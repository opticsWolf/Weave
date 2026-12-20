# weave-node 1.4 process binding

The [1.3 process binding](../1.3/process.md) defines frame lengths,
values, and ordinary requests and replies. The following additions
apply when the component binds 1.4 and the child's initial hello says
`"revision": "weave-node 1.4"` or a newer minor. A host bound to an
older revision continues to use that revision's messages. A service
component requires 1.4.

The initial hello may include `"contracts":{"okf-ops":"1"}`, a map
from additional contract names to the versions this child serves. If
the set has a catalog pairing, the host checks the declared contracts
against the pairing and manifest. A required revision that is missing
or incompatible is a load error naming the required and actual
revisions. Unpaired children need no additional declarations.

The host starts one process per service set when the set loads. It
sends all of the service component's requests to that process. There
is at most one ordinary request awaiting a reply on that pipe. RPCs
and detached work can make progress independently. After a crash the
host restarts the service with backoff. Each resident instance rebuilds
on its next compute from the state passed by the host. A child exits
when its stdin closes, including while work is in flight.

Unloading the set stops its service. Existing nodes and their saved
state stay in the document. Computes fail with an error that names
the unloaded set and explains how to load it again. A successful load
reattaches existing nodes. Pending detached runs finish as interrupted.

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
