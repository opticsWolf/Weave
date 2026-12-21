# M5 plugin host design

The process binding adds weave-node 1.4. The manifest adds weave-plugin
1.2. The process framing and value encoding stay shared with 1.3. The
new process binding is negotiated independently of the library and Wasm
bindings. A host bound to an existing 1.3 component keeps the existing
request and reply sequence when its child reports 1.3.

Silk uses the `silk` namespace. Craie is the CodeRadar plugin and uses
`craie` for its namespace and `craie-rpc` for its RPC contract.

| Plan | Host boundary |
|---|---|
| §7.1 | Parse service mode in `weave-plugin/src/manifest.rs`. Start and stop the service with its set through `weave-provider/src/lib.rs`. Put the service supervisor beside `ProcessBackend` in `weave-provider/src/process.rs`. It owns the pipe, the restart backoff, and each child's generation. The next compute in a new generation rebuilds from the state supplied by the engine. |
| §7.2 | Route detached frames in the service transport. The provider kernel hands over the engine's `weave_core::LiveHandle` and returns `KernelOutput::Detached`. Use a timer and lossless text accumulation per node, following the in-process Silk path. Deliver pending text before terminal effects, and complete each lost instance as interrupted on child failure. |
| §7.3 | Add scoped consent in `weave-plugin/src/capability.rs`. The process transport delivers child requests to `weave-control`. The owning session dispatches built-in methods through the normal control handler and undo path. Subscriptions use the session's event source and are removed when the connection dies. |
| §7.4 | Claim the set's RPC namespace during plugin load, alongside the session's existing namespace checks. The provider exposes a service endpoint. `weave-control/src/server.rs` hands routed calls to background tasks and takes their completions back on the control loop. Rust, Python and TypeScript process SDKs own their frame loops. The C SDK header remains the library binding. |
| §7.5 | Add the catalog in `packaging/plugins.json` and share compatibility checks between selection and load in `weave-plugin`. Expose installation and dependency provisioning through `weave-control/src/handlers/plugins.rs`. Verify archive bytes before extraction and publish the verified set under the user plugin root. Keep the existing WL306 rule and add an install hint. The consistency check reads the same catalog and emits the pairing table. |
| §7.6 | Parse `[ui]` in the manifest and verify the contract and namespace in the loader. Report each unknown surface or control by name and retain a fallback binding for it. Native surface rendering belongs to M6. |

## Wire and manifest

The 1.4 process spec defines `detached {instance}`, tagged live frames
`display`, `stream`, `progress` and `pulse`, and
`finished {instance, outputs | error}` from child to host. The host can
send `cancel {instance}`. Instance routing is tied to the current
child generation. One ordinary exchange can retain the legacy response
sequence while detached instances and RPCs are multiplexed.

The host sends `rpc {id, method, params}` and `rpc_cancel {id}`.
The child returns `rpc_result {id, result | error}`. The child sends
`control {id, request}`, wrapping a weave-control JSON-RPC request,
and receives an id-matched `control_result`. Document event
notifications use that same control channel. The ordinary request lane,
detached instances, and each direction's RPC ids have distinct routing
keys.

The 1.2 manifest schema defines `[[component]] mode = "service"`,
literal process `args`,
`[plugin] rpc` and `calls`, the `control` capability with `read`,
`edit` and `node_dev` scopes, and `[ui] contract/surfaces/controls`.
A set can own one service child. RPC claims and UI bindings address
that set's service. `plugins.install` and `plugins.ensure` are added
to the weave-control draft methods. A service unload stops the child
and interrupts detached runs. Its open nodes keep their state and
reattach when the set loads again.

A 1.4 hello can supply an optional `contracts` map for catalog pairing
checks. The shipping catalog starts empty until release pins exist.

## Concurrency and process lifetime

One reader task per child stdout pipe parses frames and hands them off.
One writer serializes outgoing frames. Each forwarded call gets its
own task and reply slot. The session loop owns document access and
receives short edit and event commands through a queue. Readers and
session code never wait for a remote reply. Completion, cancellation,
and timeout retire the pending id once. Cancellation and timeout send
`rpc_cancel` to the target, and late replies are ignored. The SDK
reader can receive new RPCs and cancellation while earlier handlers
run.

SDKs exit on stdin EOF even when a handler is busy. Windows creates the
child inside a non-inherited kill-on-close Job with silent breakaway for grandchildren.
Linux sets `PR_SET_PDEATHSIG` before exec with a parent-death race
check; the spawning thread must stay alive for the lifetime of the
child. The direct child is the unit of supervision. Grandchildren
retain their own lease and idle-exit behavior.

## Commit order and verification

1. Contract catalog, process and manifest specs, and control draft.
2. Service lifetime and state rebuild.
3. Detached lifecycle and byte-exact coalescing.
4. SDK EOF and OS orphan handling.
5. RPC namespace dispatch, cancellation, and SDK handlers.
6. Scoped control, undo, event delivery, and concurrent forwarding.
7. Catalog, digest-checked provisioning, compatibility, and WL306.
8. UI declaration validation, binding, report, and fallback.

Use provider fixtures for child lifetime, detached stream throughput,
and process death. Exercise namespace traffic, edits, subscriptions,
and cancellation through the control server. Use a temporary catalog
and local release archive for provisioning and pairing tests.
