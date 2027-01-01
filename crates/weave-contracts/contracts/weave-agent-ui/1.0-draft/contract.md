# weave-agent-ui 1.0 (draft)

The native agent and workbench surfaces. An agent plugin owns agent
logic, session state, tool execution and approval policy; Weave owns
rendering. The plugin declares which surfaces it needs and serves the
methods below. Weave draws the surfaces natively. The contract's wire
types are `weave_contracts::agent_ui`, so neither side depends on the
other's crates. `methods.json` holds every method's parameter and result
schema, with an example of each.

## Declaring surfaces

A set declares the surfaces in its manifest (weave-plugin 1.2 and later):

    [plugin]
    rpc = "silk"

    [ui]
    contract = "weave-agent-ui/1"
    surfaces = ["transcript", "composer", "decisions", "run_queue", "agent_body"]
    controls = ["model_picker", "tool_grants"]

- `contract` names the major. A major this Weave does not know is
  refused at load (WL329), as other contracts are.
- A `[ui]` table needs the set's `[plugin] rpc` namespace. Weave binds
  every surface to that namespace.
- A surface or control kind this Weave does not draw natively gets the
  existing fallback (the unknown-dock and unknown-body fallbacks for
  surfaces, `render_opaque_fallback` for controls). The load report names
  it (WL328). It never fails silently.
- In the manifest pairing (`packaging/plugins.json`), the contract is
  `"weave-agent-ui": "1"`.

## Surfaces

| Surface | What it is | Bound to |
|---|---|---|
| `transcript` | Append-only, virtualized transcript with tool-call folding, citations, markdown and code | `detached` stream deltas plus `history.page` and `blob.get` |
| `composer` | Multi-line input, submit modes, attachments, command history | `blob.put`, `prompt.submit`, `prompt.cancel` |
| `decisions` | Pending approvals: allow, deny, always; diff and dry-run preview | `decision.list`, `decision.resolve`, the `decisions` event |
| `run_queue` | Active and queued runs, stop and escalate, access and whitelist toggles | `run.list`, `run.action`, `grant.list`, `grant.set` |
| `agent_body` | Compact live status, latest output, quick actions in a canvas node; on the set's kinds with a `transcript` output | node state, the node's live handle, `run.list`, `run.action` |
| `controls` | Generic form controls declared in plugin manifests | standard manifest form bindings; no methods |

## Methods

Every method is in the declaring set's namespace: a set with
`rpc = "silk"` serves `silk.history.page`, `silk.blob.get` and so on, so
a second agent plugin serves the same contract under its own namespace.
Calls reach the set's service child as weave-node 1.4 `rpc` frames;
Weave's surfaces never block on a reply, and cancelling a view cancels
its call (`rpc_cancel`).

| Method | Reads only | Parameters | Result |
|---|---|---|---|
| `history.page` | yes | `{uid, session?, before?, limit?}` | `{session, entries, before?}` |
| `blob.get` | yes | `{hash, offset, len}` | `{hash, offset, len, size, data}` |
| `blob.put` | no | `{upload, mime, offset, size, data}` | `{received, blob?}` |
| `prompt.submit` | no | `{uid, text, mode?, attachments?}` | `{run?, queued?}` |
| `prompt.cancel` | no | `{uid, force?}` | `{}` |
| `decision.list` | yes | `{uid?}` | `{decisions}` |
| `decision.resolve` | no | `{id, verdict, note?}` | `{}` |
| `run.list` | yes | `{uid?}` | `{runs}` |
| `run.action` | no | `{uid, action}` | `{}` |
| `grant.list` | yes | `{uid?}` | `{grants}` |
| `grant.set` | no | `{id, enabled, uid?}` | `{}` |

`uid` is the agent node's uid. `session` is the conversation id; the
node's current session when absent.

### Errors

Methods answer with JSON-RPC errors in the weave-control server range:

| Code | Name | When |
|---|---|---|
| -32020 | `NOT_FOUND` | no such node, session, run, decision, grant or queue item |
| -32021 | `UNKNOWN_BLOB` | a `blob.get` for a hash the plugin does not hold |
| -32022 | `LIMIT` | a request over a bound (a chunk over 256 KiB, a zero-length chunk, a picture over 5 MiB) |
| -32023 | `REFUSED` | the plugin refused (a decision already resolved, nothing to stop) |

## Large content

Large content never rides an RPC by default.

- **Pages are bounded.** One `history.page` result holds at most 50
  entries and at most 256 KiB of JSON. `limit` above 50 is read as 50.
  `before` is an opaque cursor: pass the previous page's `before` to get
  the next older page; a page without `before` reaches the session's
  start. Entries are oldest first.
- **Bodies over 4 KiB are offloaded.** A message, tool-call argument or
  tool result over 4096 bytes travels as
  `{"kind": "blob", "preview", "size", "mime", "blob"}`: `preview` is the
  first 4096 bytes as text, cut back to the last whole UTF-8 character;
  `size` is the full byte count; `blob` is the BLAKE3 hash of the bytes as
  64 lowercase hex digits. A body of at most 4096 bytes travels as
  `{"kind": "inline", "text", "mime"?}` (`mime` absent means
  `text/plain`).
- **Previews are cached by hash.** Blobs never change, so a producer that
  stores no preview builds it once with a 4096-byte read from offset 0
  and caches it by hash. One `history.page` makes at most one such read
  per offloaded entry the first time.
- **Blobs are read in chunks.** `blob.get {hash, offset, len}` returns
  bytes `offset .. offset + len`, `len` at most 262144 (256 KiB) and more
  than 0. `data` is the bytes in standard base64 with padding; `len` in
  the result is the count returned, fewer than asked at the blob's end,
  and `size` is the blob's full size. The view fetches further chunks as
  the user scrolls, caches chunks per hash, and drops them when it scrolls
  far away. The chunks concatenate byte for byte to the blob.

## Pictures

- **An entry names its pictures.** `pictures` is a list of `{name, mime,
  size, width, height, blob}`, absent when there are none. The text of the
  entry does not repeat them. `mime` is `image/png`, `image/jpeg`,
  `image/gif`, `image/webp` or `image/svg+xml`; `width` and `height` are the
  picture's own, so the view keeps its room before the bytes arrive, and 0
  when they are not known. The bytes are read with `blob.get`, once the
  picture is on screen.
- **A view draws an SVG as a picture only**: no scripts, and nothing loaded
  from outside the file.
- **The composer sends a file with `blob.put`**, a picture or a text file
  (`text/plain`). The pieces of an upload go in
  order from offset 0, each at most 262144 bytes, all with the same `upload`,
  `mime` and `size`; `size` is at most 5242880 (5 MiB). `received` counts the
  bytes held so far, and the last piece answers with `blob`, the BLAKE3 hash.
  The prompt then carries it as an attachment whose content is a blob with an
  empty preview. A piece out of order is `LIMIT`; bytes that are not what
  `mime` says are `REFUSED`.
- **A plugin without `blob.put`** answers that it has no such method; the
  composer then says that the plugin takes no files.

## Live output

An agent node's run is a weave-node 1.4 detached compute. Its live
frames carry the transcript and the decisions:

- **Text.** A `stream` frame on port `transcript` whose value is a
  string appends that text to the newest entry. The host coalesces these
  to at most 30 flushes per second per node; the coalesced text
  concatenates byte for byte to what the run produced.
- **Structure.** A `stream` frame on port `transcript` whose value is an
  object is a transcript event: `{"kind": "entry", "entry": ...}` adds an
  entry (later text appends to it); `{"kind": "update", "entry": ...}`
  replaces the entry with that id. The host flushes pending text for the
  node before it relays an event, so order is kept.
- **Tool results follow the 4 KiB rule.** A tool result in a live run is
  sent as an entry whose content is a preview plus its hash once stored,
  never as the full text.
- **Decisions.** A `display` frame named `decisions` carries a
  `decisions` event value: `{uid, pending}`, the node's pending decisions
  in full. The host relays it to the bound `decisions` surfaces as the
  notification `<namespace>.decisions`. A surface that (re)binds reads
  the full set with `decision.list`.
- After the run's `finished` frame, the surfaces read the final state
  from `history.page` and `run.list`.

## Entries

An entry is `{id, role, at?, body}`. `role` is `user`, `assistant`,
`system` or `tool`. `body.type` is:

- `message`: `{content, citations?}`, markdown; each citation is
  `{label, target}`;
- `tool_call`: `{call, tool, args}`, folded under its result;
- `tool_result`: `{call, tool, is_error?, content}`;
- `notice`: `{text}`, a one-line status note.

## Decisions

A decision is `{id, uid, agent, tool, args, reason, chain?, preview?}`.
`preview` is `{"kind": "diff", "path"?, "diff"}` or
`{"kind": "dry_run", "summary", "detail"?}`; `diff` and `detail` follow the
4 KiB rule. `decision.resolve` takes a `verdict`:

- `allow`: allow this call once;
- `allow_run`: allow this tool for the rest of the run;
- `deny`: refuse it (`note` is said back to the agent);
- `always`: allow it from now on, as a standing grant.

## Runs and grants

`run.list` returns one row per agent node:
`{uid, label, state, run?, queue?, workers?, outcome?}`. `state` is
`idle`, `running`, `waiting` (on a decision) or `stopping`. `outcome` is
how the last run ended: `completed`, `stopped`, `failed {message}` or
`rounds_exhausted {rounds}` (which `continue` resumes).

`run.action` takes `{uid, action}`, `action` tagged by `action`: `send`,
`queue`, `steer`, `interrupt` (each with `text`), `soft_stop`,
`force_stop` (the escalation), `clear`, `continue`,
`set_mode {item, mode}`, `remove {item}`, and `worker {worker, op}` with
`op` `steer {text}` or `stop`.

`grant.list` returns access and whitelist rows:
`{id, kind, subject, scope, group?, uid?, granted_by?, expires?, floor?, enabled}`,
`kind` being `grant` (a standing permission), `pin` (a pinned artifact on
the whitelist) or `tool` (a tool an agent may use). `grant.set {id, enabled}`
toggles a row; turning a grant or pin off revokes it.

## Compatibility

Readers ignore fields they do not know. A minor revision only adds:
optional fields, methods, surfaces, and values of the tagged unions. A
reader that meets an unknown `body.type`, preview `kind` or surface
draws the generic fallback. Anything else is a new major.
