# ACP, AHP and Silk: protocol fit review

**Reviewed:** Weave `c48a93d` (`dev_gui`), Silk `777b6db` (`dev`), 2026-11-16  
**Scope:** whether Weave and Silk should implement ACP, AHP, or neither; what each protocol would solve; how Silk’s existing runtime maps onto them; and what a realistic implementation path looks like.  
**Method:** static review of Weave and Silk code and documentation, plus current protocol documentation researched with Gossamer on 2026-11-16.

**Verification note:** this is a design review, not an interoperability test. No ACP or AHP client was run against Silk for this review, and the Silk/Weave test suites were not executed here. Protocol claims are from the cited external documentation. Silk's own architecture documents have some drift from the code (see §2.9), so the code is treated as authoritative for Silk behaviour.

---

## Executive summary

- **Implement ACP (Agent Client Protocol) first**, as an adapter around Silk’s existing Qt-free agent runtime. It is the lowest-risk, highest-leverage protocol for Silk: it reuses `AgentLoop`, `RunControl`, `DecisionSeam` and the typed event stream, and it makes Silk usable from ACP-compatible editors and external agents.
- **Do not implement IBM’s Agent Communication Protocol.** It is a different protocol that merely shares the “ACP” acronym; it merged into A2A under the Linux Foundation in August 2025, and its repository was archived. If agent-to-agent delegation is the requirement, target **A2A**.
- **Implement AHP only when shared, replayable, multi-client agent sessions are a product requirement.** AHP is the right fit for Weave’s multi-front-end future (Qt, GPUI, web, mobile, editor) and Silk’s long-running sessions, but it is a much larger state-model commitment. It is **not** needed for multi-client graph editing: Weave’s control API already provides that.
- **ACP and AHP compose.** ACP is the 1:1 agent communication layer below a host; AHP is the multi-client coordination layer above it. The clean architecture is AHP upstream to clients and ACP downstream to agents — or AHP directly over Silk’s native `AgentLoop` if no external agent protocol is involved.
- **The first implementation prerequisite is a real session store.** `event_sink` is a deliberately redacted audit log, not a transcript; ACP `session/load` and AHP replay need full conversation/tool/plan state. Do not weaken the audit sink to serve them — add a separate full-content session store with its own retention and access rules.
- **For a Rust-only Weave**, an ACP or AHP process boundary may be the cleanest way to keep using Silk without porting its 40 Qt node classes: Silk’s `functions/` runtime is already Qt-free, and both protocols are process-level interfaces.

One-line recommendation:

> **ACP is Silk’s external interface; AHP is Weave’s multi-client agent-session layer. Do ACP now, design sessions so AHP can follow, and do not implement IBM ACP.**

---

## 1. The acronyms are not interchangeable

| Name | What it is | Status / fit |
|---|---|---|
| **ACP — Agent Client Protocol** | JSON-RPC 2.0 protocol for an editor/client to drive one coding agent. Local agents run as subprocesses over stdio; remote HTTP/WebSocket support is in progress. Sessions, prompt turns, streamed updates, tool calls, permission requests, files/terminals, MCP server configuration. | **Strong fit for Silk.** This is the ACP to implement |
| **ACP — Agent Communication Protocol** (IBM BeeAI) | REST-based agent-to-agent messaging. | **Do not implement.** Merged into A2A in August 2025; repository archived |
| **AHP — Agent Host Protocol** | State-synchronization protocol for agent sessions. Channels, snapshots, ordered actions, `serverSeq`, replay, optimistic reconciliation, multiple clients. | **Strong fit for multi-client Weave/Silk sessions**, but a large commitment |
| **A2A** | Linux Foundation protocol for delegating tasks to independent agents: Agent Cards, tasks, artifacts, streaming and push notifications. | Use only if cross-vendor agent delegation is needed |
| **MCP** | Tool/resource access for agents. | Already supported by Silk; ACP/AHP do not replace it |

ACP’s own documentation states that the IBM Agent Communication Protocol is an unrelated project with the same acronym, and that it merged into A2A under the Linux Foundation; its repository was archived in August 2025. See [ACP and other protocols](https://agentclientprotocol.com/get-started/related-protocols).

So the real decision is:

```text
ACP (Agent Client Protocol)  vs  AHP
```

and, separately:

```text
A2A, if external agent-to-agent task delegation is required
```

---

## 2. What Silk actually is

Silk is not just a collection of Qt nodes. It already has a substantial Qt-free agent runtime.

Current tree measurements:

| Layer | Lines | Qt? | Character |
|---|---:|---|---|
| `functions/` | ~43,400 | **No** (zero PySide6 imports) | Agent runtime, tools, approvals, MCP, orchestration |
| `nodes/` | ~16,100 | Yes | Weave node shells |
| `widgets/` | ~3,700 | Yes | Docks, dialogs, decision inbox |
| `tests/` | ~25,300 | Mixed | Runtime and node tests |

The runtime layer is documented in [`docs/architecture/`](../weave/plugins/silk/docs/architecture/README.md), especially:

- [Layers](../weave/plugins/silk/docs/architecture/01-layers.md)
- [Wiring at a glance](../weave/plugins/silk/docs/architecture/02-wiring.md)
- [The two protocol contracts](../weave/plugins/silk/docs/architecture/03-protocols.md)
- [The agent loop](../weave/plugins/silk/docs/architecture/04-agent-loop.md)
- [Lifecycle and failure semantics](../weave/plugins/silk/docs/architecture/05-lifecycle-and-failure-semantics.md)
- [Multi-agent](../weave/plugins/silk/docs/architecture/12-multi-agent.md)
- [Event streams](../weave/plugins/silk/docs/architecture/15-event-streams.md)
- [Thread model](../weave/plugins/silk/docs/architecture/16-thread-model.md)

### 2.1 The agent loop

[`functions/agent_loop.py`](../weave/plugins/silk/functions/agent_loop.py) is a synchronous generator that owns turns, not tools and not the model request:

- one model request per round;
- tool batches through `ToolRegistry` (`ToolBox`);
- reflection and retry nudges;
- compaction;
- budget gates;
- stop, steer and interrupt handling;
- a typed event stream.

Its two contracts are pinned in [`functions/protocols.py`](../weave/plugins/silk/functions/protocols.py): `AgentEngine` and `ToolRegistry`.

### 2.2 Typed events

[`functions/stream_events.py`](../weave/plugins/silk/functions/stream_events.py) defines the one vocabulary:

- `run.start`, `model.delta`
- `tool.call`, `tool.result`
- `reflection`, `run.steered`, `model.switch`
- `usage_limit`, `error`
- `final_result`, `run.result`
- `run.finished`, `model.request`, `model.response`
- `tool.denied`, `plan.summary`, `compaction`
- `decision.request`, `decision.response`
- `chat.turn`, `worker.event`, `context.cleared`

Every wire event carries `type`, `ts`, `run_id`, `seq` and agent identity. That is already close to what both ACP and AHP need; the gap is mapping, not invention.

### 2.3 Run control

[`functions/run_control.py`](../weave/plugins/silk/functions/run_control.py) provides:

- `queue`: a prompt for the next run;
- `steer`: joins the current run at its next step;
- `interrupt`: cuts the current action and carries on with the message;
- soft stop and force stop;
- a tree of child controls for delegated workers, so a parent stop reaches every worker.

This maps directly to ACP `session/cancel` and to AHP turn/cancel/pending-message actions.

### 2.4 Human decisions

[`functions/decision_seam.py`](../weave/plugins/silk/functions/decision_seam.py) is a run-scoped blocking seam for:

- tool approval;
- acknowledge/continue checkpoints;
- release of a paused step.

Every failure path denies. [`functions/decision_registry.py`](../weave/plugins/silk/functions/decision_registry.py) is a central directory of waiting agents for the Decision Inbox, but only the asking node — or a mirror of it — may answer a live request. That is a deliberate safety invariant, not an accident.

### 2.5 Event durability is not session durability

This distinction is load-bearing for both ACP and AHP, so it is worth stating precisely.

[`functions/event_sink.py`](../weave/plugins/silk/functions/event_sink.py) writes one JSONL file per run to `~/.weave/silk/runs/`, but it is deliberately **metadata-only**. Its module docstring says:

> “A file on disk outlives the run and the window it was shown in, so the sink replaces every free-text field with its *length* … What is left answers ‘what happened, in what order, how big’ and never ‘what did it say’.”

Its `redact()` function rewrites content fields:

```python
REDACTED = (
    "delta", "cumulative_text", "text", "content", "result", "message",
    "answer", "response", "prompt", "system_prompt", "instructions",
    "summary", "note", "goal",
)

if key in REDACTED:
    out[f"{key}_chars"] = _sizeof(value)
elif key == "tool_args":
    out["tool_args_keys"] = sorted(str(k) for k in args)
    out["tool_args_chars"] = _sizeof(value)
```

So a run log may contain:

```json
{"type": "model.delta", "delta_chars": 42, "run_id": "...", "seq": 7}
{"type": "tool.call", "tool_name": "read_file", "tool_args_keys": ["path"], "tool_args_chars": 38}
```

It will not contain the 42 characters of model output, or the actual path argument.

That is intentional. The sink is for auditing a long run after compaction dropped turns, and for answering “how many tool calls?”, “how large was the output?” and “did it fail?”. It is not a transcript. It is also:

- **off by default** — the `run_log` hook must be enabled;
- **bounded** to `max_lines` per run;
- **pruned** to the newest `keep_runs` files;
- **disabled** after one `OSError`.

So it is not authoritative session state even for metadata, let alone content.

#### 2.5.1 The graph wire is also not a full transcript

[`functions/stream_events.py`](../weave/plugins/silk/functions/stream_events.py) `to_wire()` drops some content fields for the graph wire:

- `EventToolResult.result`;
- `EventDelta.cumulative_text`;
- `EventStart.system_prompt`.

It keeps other content, such as a delta’s text, tool-call arguments and `chat.turn`, because those are useful to a widget showing the live run. But the graph wire is still an observation channel, not a durable, replayable session store. The ACP adapter should consume the **typed events** while the run is live and persist what it needs; it should not depend on either the graph wire or the audit sink as its history.

#### 2.5.2 Why ACP needs more than the sink

ACP has two related session methods:

- `session/resume` restores the agent’s context without replaying history;
- `session/load` replays the **entire conversation** to the client as `session/update` notifications.

The ACP specification for [`session/load`](https://agentclientprotocol.com/protocol/v1/session-setup#loading-a-session) says the agent **MUST replay the entire conversation** to the client, using the same update/chunk/patch semantics as live delivery. That includes things such as:

- user message chunks;
- assistant message chunks;
- tool calls;
- tool-call updates and results;
- plans;
- possibly diffs, terminals and other ACP content blocks.

A redacted record such as `delta_chars: 42` cannot be replayed as an ACP message. `tool_args_keys: ["path"]` cannot reconstruct the file path. `content_chars: 12000` cannot reconstruct a tool result. If Silk advertises `loadSession` support, it needs a full session store that survives process restarts.

If it does not have one yet, the honest staging is to support live sessions and `session/resume`-style context restore, but **do not advertise `loadSession`** until the full transcript exists. That is better than advertising a capability that silently loses the conversation.

#### 2.5.3 What Silk has today is only partial

| Store | Full content? | Scope | Suitable for ACP `session/load`? |
|---|---|---|---|
| `AgentNode._history` | Yes for model messages | Node instance, saved in the graph file | **Partial** — text context, but node-scoped and missing UI/session metadata |
| `stream_events` live | Mostly | In-process, ephemeral | Good for live mapping, not replay after restart |
| `event_sink.py` | **No** — metadata only | Run audit log | **No** |
| `HistoryLedger` | Full turn text plus tool names/files | Optional memory ledger | **Partial** — not a full ACP transcript; optional dependency |
| A new session/transcript store | Full turns, tool calls/results, plans, decisions | Per ACP session | **Yes** |

**`_history` is not enough by itself.** [`nodes/agent.py`](../weave/plugins/silk/nodes/agent.py) persists `_history` via `get_state`/`restore_state`, so a saved graph can restore the model context. But it belongs to the Agent node, not to an ACP session id; it is tied to a graph document; and it contains model-facing messages, not necessarily the UI-level event sequence, plans, decision requests/responses and steered turns. An ACP session should survive without the graph being open.

**`HistoryLedger` is not enough either.** [`functions/ledger.py`](../weave/plugins/silk/functions/ledger.py) `HistoryLedger.record_turn()` stores full turn text and tool names/files, which is valuable memory. But it is an optional ledger backend (`macrame-db`), it is memory/recall-oriented, and it does not carry every ACP wire detail — tool arguments, tool results, plans/diffs and decision events are not all there. It could be a component of a session store, but not the whole thing.

#### 2.5.4 What a full transcript store must hold

For ACP, the store should be keyed by ACP `sessionId` and contain enough to replay the conversation, for example:

- session metadata: `cwd`, MCP servers, model/role/toolset configuration;
- turns: user and assistant messages, timestamps, stop reason;
- steered and interrupting user messages;
- tool calls: call id, name, arguments, result/error, status;
- plans and plan updates;
- permission requests and responses, including “allow once”/“allow always” outcomes;
- usage/cost data if needed;
- an ordering cursor or sequence for replay.

This is separate from the audit sink. The audit sink should stay redacted because it is a debug artifact that outlives the run. The transcript store needs its own access control, retention and privacy policy because it contains the actual conversation.

> **Do not weaken `event_sink` to make ACP work. Add a separate, explicitly full-content session store for ACP/AHP, with its own retention and access rules.**

#### 2.5.5 AHP needs the same thing, for the same reason

AHP is state-based and replayable. A client that reconnects with `lastSeenServerSeq` needs the host to replay actions and/or provide a snapshot of chat state. That state must include actual turns, deltas, tool calls and results. `event_sink` cannot provide that either.

So whether you implement ACP or AHP, the first real prerequisite is:

```text
a full Silk session/transcript store
        ≠
the redacted run audit log
```

AHP adds one more requirement on top: the store must be reducible to authoritative state trees and ordered actions, not merely a linear conversation log.

### 2.6 Agent messages and orchestration

[`functions/messaging.py`](../weave/plugins/silk/functions/messaging.py) defines `AgentMessage`:

- `content`, `sender`, `recipient`;
- `kind`: `task | result | error | status | handoff`;
- `correlation_id`, `parent_id`;
- `artifacts`;
- `id`, `ts`.

That is an A2A-like envelope, but it is a graph-wire value, not an A2A wire protocol. The orchestrator’s `delegate` tools use it for in-graph delegation with depth and cycle guards.

### 2.7 Graph control

[`functions/control_seam.py`](../weave/plugins/silk/functions/control_seam.py) drives a Weave graph through the control API. It is how an agent places, configures, evaluates and reads nodes without Qt. This is separate from ACP/AHP: graph editing is Weave’s domain.

### 2.8 MCP

[`functions/mcp_session.py`](../weave/plugins/silk/functions/mcp_session.py) owns one live MCP session per server and shares it downstream. ACP also passes MCP server configuration to an agent; Silk already has the client machinery, so ACP should configure/reuse MCP, not duplicate it.

### 2.9 Documentation drift

Silk’s docs are not fully current:

- [`05-lifecycle-and-failure-semantics.md`](../weave/plugins/silk/docs/architecture/05-lifecycle-and-failure-semantics.md) still says runs are atomic and there is no mid-run steering. The current code implements `RunControl`, `EventSteered`, queue/steer/interrupt and worker control trees.
- [`OPEN_TOPICS.md`](../weave/plugins/silk/docs/OPEN_TOPICS.md) “Deliberately not planned” still lists mid-run steering and continuable subagents among things not planned; the code has moved past parts of that.
- The older `ARCHITECTURE_REVIEW_DEEP_DIVE.md` describes ~35.9k lines/106 files; the current tree is substantially larger.

Treat the code and the newer parts of `DESIGN_SPEC_DRAFT.md` as authoritative for protocol mapping.

### 2.10 Relevance to the Rust switch

Silk’s plugin manifest declares:

```toml
[[component]]
id = "silk.nodes"
provider = "python"
module = "silk"
```

A Rust-only Weave refuses `provider = "python"` components; it needs `native`, `wasm`, or `process`. See [`rust/crates/weave-control/src/native_plugins.rs`](../rust/crates/weave-control/src/native_plugins.rs) and [`rust/crates/weave-provider/src/lib.rs`](../rust/crates/weave-provider/src/lib.rs).

An ACP/AHP process boundary is therefore valuable for the Rust transition: Silk’s Qt-free `functions/` runtime can run as an external process while the Rust core/GPUI speaks a protocol to it. That avoids converting Silk’s 40 Qt node classes just to use the agent runtime.

---

## 3. ACP: the right fit for Silk’s edge

### 3.1 What ACP defines

ACP is JSON-RPC 2.0 with methods and notifications. The core flow:

1. `initialize` — negotiate versions and capabilities.
2. `session/new` — create a session with a working directory and MCP servers.
3. `session/prompt` — send a user turn.
4. `session/update` — stream text, plans, tool calls, tool results and notices.
5. `session/request_permission` — ask the client to approve a tool call.
6. `session/cancel` — interrupt processing.
7. `session/load` / `session/resume` — replay or restore a session.

Local agents normally run as subprocesses over stdio. Remote agents over HTTP/WebSocket are a work in progress. ACP reuses MCP JSON representations where possible and adds coding UX types such as diffs, plans, terminals and permission options. See [ACP introduction](https://agentclientprotocol.com/get-started/introduction), [architecture](https://agentclientprotocol.com/get-started/architecture), [session setup](https://agentclientprotocol.com/protocol/v1/session-setup), and [tool calls](https://agentclientprotocol.com/protocol/v1/tool-calls).

### 3.2 Silk as an ACP agent

This is the strongest, lowest-risk fit.

| ACP | Silk today | Adapter work |
|---|---|---|
| `session/new` (`cwd`, `mcpServers`) | sandbox roots, `MCPBundle` | Map cwd to `FileGrants`/sandbox; map MCP config to `MCPSession` |
| `session/prompt` | `AgentLoop.run(...)` | Convert ACP content blocks to a Silk prompt |
| `session/update` | typed events | Map `EventDelta`, `EventToolCall`, `EventToolResult`, `EventPlan`, `EventChatTurn` to ACP updates |
| `session/request_permission` | `DecisionSeam` | Ask the ACP client; map outcome to approval/denial/remember |
| `session/cancel` | `RunControl` force stop | Forward to the run |
| `session/load` / `session/resume` | `_history`, `chat.turn` | Persist and replay a full transcript in a new session store; the redacted event sink cannot do this (§2.5) |

**What it solves:**

- Any ACP-compatible editor can drive Silk: Zed, Cursor, Copilot CLI, Gemini CLI, Claude Agent, Codex, OpenCode and many others.
- Silk’s tools, approvals, plans and cancellations appear in the editor’s native UI.
- No custom editor integration per editor.
- The adapter can run headless: import `functions/` only, no Qt, no Weave canvas.
- It gives the Rust/GPUI path a clean process boundary to Silk.

**What it does not solve:**

- Multiple clients on one session. ACP assumes one client, even though one connection can carry several concurrent sessions.
- A shared authoritative chat/turn state.
- Reconnect/replay for several observers.
- Graph editing; that remains Weave’s control API.

**Gaps and risks:**

- ACP is trusted-client oriented; it is not a sandbox. Silk’s `ToolBox` sandbox and `FileGrants` must remain the hard ceiling. Do not let ACP filesystem/terminal capabilities silently bypass them.
- `session/load` needs full conversation replay. Silk’s `_history` is full for model messages, but `event_sink` is metadata-only; the ACP adapter needs its own full transcript store or a new full-history sink. See §2.5 for what is missing and what the store must contain.
- ACP content blocks and Silk’s tool schemas differ; the adapter should consume typed events directly, not `to_wire` (which redacts content).
- Remote ACP transport is not yet stable; stdio is the reliable target.
- Nested ACP agents need depth/cycle guards and budget nesting; Silk already has those concepts for graph delegation, but they must be applied to ACP subagents.

### 3.3 Silk as an ACP client

This is the second, larger fit: let Silk use external ACP agents as subagents.

- A new `WorkerSpec`/orchestrator backend could run an external ACP agent.
- ACP permission requests relay to Silk’s parent `DecisionSeam` via `RelaySeam`.
- ACP file/terminal access maps to Silk `FileGrants` and tool policy.
- The external agent’s session is one ACP session; Silk’s worker budget and depth guards still apply.

**What it solves:**

- External coding agents become available to Silk’s orchestrator without a bespoke integration for each vendor.
- Standard permission and cancellation semantics.
- A2A-style delegation remains for task handoff; ACP is for interactive subagent turns.

**Risks:**

- Nested agents create nested approvals and budget accounting.
- External agents may have their own filesystem/terminal authority; Silk’s sandbox cannot be assumed to constrain them.
- ACP is session-oriented, not a one-shot tool; wrapping it as a tool requires care.

Start with Silk as the ACP agent. Add the client side after the server side is stable.

### 3.4 ACP and the Rust core

The official ACP SDKs include Rust and Python:

- Rust: [`agent-client-protocol`](https://crates.io/crates/agent-client-protocol) / [`agent-client-protocol-schema`](https://crates.io/crates/agent-client-protocol-schema)
- Python: [`python-sdk`](https://github.com/agentclientprotocol/python-sdk)

That makes ACP a natural boundary for a Rust GPUI front end:

```text
Rust GPUI / Rust core
        │ ACP client
        ▼
Silk ACP agent process (Python, Qt-free functions/)
        │
        └── Silk tools / models / Weave control API
```

This is a practical way to keep Silk’s runtime while moving the UI and engine to Rust.

---

## 4. AHP: the right fit for shared agent sessions

### 4.1 What AHP defines

AHP is a client-facing state-synchronization protocol for agent experiences. It is:

- **state-first:** clients render from immutable state trees and apply actions through reducers;
- **host-authoritative:** the host owns the state and sequences outcomes;
- **multi-client:** many clients share one session;
- **replayable:** clients reconnect with `lastSeenServerSeq` and receive missed actions;
- **transport-agnostic:** any reliable, ordered, bidirectional stream; WebSocket is common;
- **agent-agnostic:** it does not define tools, model providers or agent loops.

Core concepts:

- channels: `ahp-root://`, `ahp-session:/`, `ahp-chat:/`, terminals, changesets, automations, telemetry;
- actions wrapped in `ActionEnvelope` with `serverSeq` and origin;
- snapshots plus subsequent actions;
- optimistic client updates reconciled against the host;
- turn ownership, cancellation and tool-call confirmation arbitration.

See [AHP doctrine](https://microsoft.github.io/agent-host-protocol/guide/doctrine), [what is AHP](https://microsoft.github.io/agent-host-protocol/guide/what-is-ahp.html), [AHP and ACP](https://microsoft.github.io/agent-host-protocol/guide/ahp-and-acp.html), [actions](https://microsoft.github.io/agent-host-protocol/guide/actions.html), and [lifecycle](https://microsoft.github.io/agent-host-protocol/specification/lifecycle.html).

### 4.2 Why AHP fits Silk

Silk’s current multi-client story is node-local:

- each `SilkAgentNode` owns `_history`, `_session_id`, `RunControl` and the decision seam;
- the `events` port is a stream, explicitly “previews, never truth”;
- `event_sink` is redacted metadata;
- `ChatDisplay` rebuilds a log from `chat.turn` events;
- `DecisionRegistry` is a directory of waiting agents, not a shared state authority;
- `Task Hub` is a database projection over plans, not a live session view;
- a late client cannot replay missed deltas/tool results;
- multiple clients cannot safely contend for turn ownership or a permission answer.

AHP directly addresses those gaps.

| Silk today | AHP concept |
|---|---|
| `AgentLoop` run | `chat/turnStarted` → `chat/delta` / `chat/toolCall*` → `chat/turnComplete` |
| `stream_events` | chat actions, not ephemeral notifications |
| `RunControl` queue/steer/interrupt | pending messages, turn ownership, `chat/turnCancelled` |
| `DecisionSeam` | `chat/toolCallReady` → `chat/toolCallConfirmed` input request |
| `_history` / `ChatDisplay` | `ChatState.turns`, snapshots and replay |
| `event_sink` | **not sufficient** — audit metadata, not host state or snapshots |
| `DecisionRegistry` | host-level catalogue of outstanding requests |
| `Task Hub` | still a domain view; AHP does not model plans |

### 4.3 What AHP would solve or simplify

- **Multiple clients:** Qt canvas, GPUI, a web client, a mobile client and an editor can all observe and control one live agent session.
- **Reconnect and replay:** no lost deltas or tool results after a disconnect; snapshot fallback when the action log has rolled.
- **Turn ownership:** only one turn per chat; every client sees `turnStarted` and knows the chat is busy.
- **Permission arbitration:** any authorised client can answer a tool confirmation; the host accepts the first valid answer and rejects the rest.
- **Cancellation:** any client can cancel; the host sequences it and all clients see the result.
- **Durability:** a real session/action store instead of in-memory node history plus a redacted debug log.
- **UI simplification:** `ChatDisplay`, `PlanViewer`, `RunQueueView` and `DecisionInbox` become views over shared state instead of separate stream consumers.
- **Rust GPUI:** the official AHP Rust client can drive a GPUI agent panel without reimplementing session semantics.

### 4.4 What AHP would not solve

- **Graph editing.** Weave’s control API already owns graph state, undo, graph events and multi-client graph edits. AHP is for agent sessions, not the canvas.
- **Tool definitions.** That is MCP/Silk’s toolbox.
- **Agent reasoning.** AHP is a presentation/synchronization layer.
- **Cross-vendor task delegation.** That is A2A.
- **Security.** AHP is not a sandbox; it needs transport auth, session access control and the same approval invariants.

### 4.5 Overlap with Weave’s control API

Weave’s control API already has AHP-like mechanics for graph state:

- event sequence numbers (`last_seq`);
- `events.subscribe(since:)`;
- `events_since(since)`;
- `dropped_since(since)`;
- snapshots via `graph.describe`;
- multiple connections and a server-owned request queue.

See [`rust/crates/weave-control/src/lib.rs`](../rust/crates/weave-control/src/lib.rs) and [`rust/crates/weave-control/src/server.rs`](../rust/crates/weave-control/src/server.rs).

That is important: **you do not need AHP to get Qt and GPUI editing the same graph.** You need AHP only to get them sharing the same **agent** session. Keep the boundary explicit:

```text
Weave control API  → graph state, undo, graph events
AHP                → agent session state, turns, tool calls, decisions
```

### 4.6 Cost and risks

AHP is a much larger commitment than ACP:

- You must move session ownership out of `SilkAgentNode` into a host, or wrap the node behind one.
- You need authoritative state trees, reducers, action schemas, snapshots and replay.
- You need full transcript storage; the current redacted `event_sink` is not enough.
- You need transport auth and per-session access control.
- AHP is young; some surfaces are marked “early development”, and version/capability negotiation is mandatory.
- You need to preserve Silk’s safety invariants while allowing any authorised client to answer a permission request. “Any client can answer once” is an AHP policy, while Silk currently enforces “only the asking node or its mirror may answer”.
- You may end up with two protocols in Weave unless the graph/session boundary is kept clear.

The [`ahp-acp-gateway`](https://github.com/formulahendry/ahp-acp-gateway) project is a useful reference: it is an AHP WebSocket host for ACP agents, with persistent sessions, replay, reconnect, permissions and SQLite state. It demonstrates the composition and shows the amount of state plumbing AHP expects. It is not a drop-in Silk integration.

---

## 5. A2A and the IBM ACP question

The IBM Agent Communication Protocol is **not** the Agent Client Protocol. It is a REST-based agent-to-agent protocol that merged into A2A under the Linux Foundation in August 2025; its repository was archived. Implementing it today would target a superseded specification.

A2A is the current standard for cross-vendor task delegation:

- Agent Card describes skills and endpoint;
- tasks have lifecycle and artifacts;
- streaming and push notifications;
- suitable when an agent hands a task to an independent agent and does not need to drive every turn.

Silk’s `AgentMessage` and orchestrator are already an internal A2A-like model. If external interoperability becomes a requirement, add an A2A bridge later:

- map `AgentMessage.kind` to A2A task states;
- map `artifacts` to A2A artifacts;
- expose an Agent Card;
- keep ACP for interactive, turn-by-turn coding agents and A2A for task handoff.

Do not use A2A as a replacement for ACP; they have different interaction models.

---

## 6. Decision matrix

| Requirement | ACP (Agent Client Protocol) | AHP | A2A | Weave control API |
|---|---|---|---|---|
| Zed/IDE drives Silk | **Yes** | No | No | No |
| Silk drives external coding agents | **Yes** (client) | No | No | No |
| Multiple clients share one live agent session | No (1:1) | **Yes** | No | No |
| Reconnect/replay of agent stream | No | **Yes** | Partial (tasks) | No |
| Permission arbitration across clients | No | **Yes** | Partial (`input-required`) | No |
| Durable agent session/transcript | Partial (`session/load`) | **Yes** | Task state | No |
| Multi-client graph editing | No | No | No | **Yes, already** |
| Cross-vendor task delegation | No | No | **Yes** | No |
| Tool/resource access | MCP | MCP channel | No | No |

---

## 7. Recommendation

### 7.1 Choose by the missing capability

- **Editors and external agents should talk to Silk** → **ACP agent**.
- **Silk should drive external coding agents** → **ACP client**.
- **Qt/GPUI/web/mobile should share one live agent session** → **AHP**.
- **Cross-vendor task delegation** → **A2A**.
- **Humans and agents should edit the same graph** → **Weave control API** (already there).

### 7.2 If you can only do one: do ACP

ACP is an adapter, not a redesign:

- it reuses `AgentLoop`, `RunControl`, `DecisionSeam`, `stream_events` and `MCPBundle`;
- it does not require moving session ownership;
- it gives immediate ecosystem value;
- it works headless, which suits the Rust/GPUI direction;
- it is the smallest change that makes Silk broadly accessible.

### 7.3 Do AHP second, only when multi-client is real

AHP is the right architecture for shared sessions, but it should follow a stable ACP/session model:

- first define a proper Silk session store (full transcript, tool calls, decisions);
- then expose that state through an AHP host;
- keep Weave’s graph control API separate;
- start with `ahp-root://`, `ahp-session:/`, `ahp-chat:/`; skip terminals, changesets, automations and the MCP channel until needed;
- use the AHP Rust client for GPUI and a Python/JSON-RPC client for Qt if necessary.

### 7.4 Do not implement IBM ACP

If cross-vendor delegation is required, target A2A. The IBM protocol is archived and merged.

---

## 8. Concrete implementation plan

### Phase 1: ACP agent adapter for Silk

Add a Qt-free ACP server around the existing runtime.

Suggested modules:

```text
weave/plugins/silk/functions/acp_agent.py       # JSON-RPC server, session lifecycle
weave/plugins/silk/functions/acp_session.py     # ACP session <-> Silk history/toolset
weave/plugins/silk/functions/acp_events.py      # typed events -> session/update
weave/plugins/silk/functions/acp_permissions.py # DecisionSeam <-> request_permission
weave/plugins/silk/functions/acp_transcript.py  # full-content session store/replay
```

Responsibilities:

- `initialize`: advertise capabilities.
- `session/new`: map `cwd` to sandbox roots; create/reuse MCP sessions; construct `GraphEngine`, `ToolBox`, `RoleBinding`, `AgentLoop`.
- `session/prompt`: convert content blocks to a Silk prompt and run `AgentLoop`.
- `session/update`: map typed events to ACP updates. Consume typed events, not `to_wire`, so text and tool results are not redacted.
- `session/request_permission`: block on `DecisionSeam`; map ACP `allow_once`/`allow_always`/`reject_once`/`reject_always` to Silk grants.
- `session/cancel`: `RunControl.request_stop(force=True)`.
- `session/load`: replay the full transcript; persist it in a new full-content session store, not `event_sink`.
- `session/resume`: restore context without replay. Do not advertise `loadSession` until the transcript store exists.

Tests:

- in-process fake ACP client over stdio;
- prompt → delta → tool call → permission → result → run result;
- deny and timeout paths;
- cancel;
- `session/load` replay from the full transcript store;
- the audit sink remains redacted and is not used as session state;
- no Qt import;
- sandbox/FileGrants preserved;
- a tool permission cannot bypass the approval floor.

### Phase 2: ACP client for external agents

Add an external-agent backend for `WorkerSpec`/`Orchestrator`:

- ACP client session per worker;
- permission relay through `RelaySeam`;
- file/terminal capabilities mapped to Silk grants;
- shared budget/depth/cycle guards;
- session ownership and cleanup on worker exit.

This is optional; do it after the agent adapter is stable.

### Phase 3: AHP host for shared sessions

If multi-client becomes required:

- create a `silk-host` process (or a Weave `agent-host` service) that owns Silk sessions;
- expose AHP root/session/chat channels over WebSocket;
- map `AgentLoop` events to AHP actions;
- map `RunControl` to pending messages, turn cancellation and turn ownership;
- map `DecisionSeam` to tool-call confirmation input requests;
- persist authoritative state and an action log (SQLite is a reasonable reference, as `ahp-acp-gateway` does), built on the full session/transcript store from §2.5 — not on `event_sink`;
- implement snapshot + `serverSeq` replay and `lastSeenServerSeq` reconnect;
- use the AHP Rust client for GPUI; keep Qt on a Python/JSON-RPC client initially;
- keep Weave graph editing on the control API.

Start with one chat per agent and no terminals/changesets/MCP channels. Add channels only when needed.

### Phase 4: A2A bridge, only if required

- Agent Card for Silk;
- task/message mapping from `AgentMessage`;
- artifacts from tool results;
- streaming/push notifications;
- external agent discovery.

This is a separate integration, not part of the ACP/AHP core.

---

## 9. Security and invariants

Both protocols need explicit security rules.

- **ACP is not a sandbox.** ACP assumes a trusted editor/agent relationship. Silk’s sandbox, `FileGrants`, role gates and approval floor must remain authoritative. ACP file/terminal capabilities should be opt-in and grant-backed.
- **AHP is not a sandbox.** AHP controls client access to session state; transport auth and per-session authorization are separate. A remote AHP host must not expose agent sessions without authentication.
- **Do not auto-approve.** ACP permission requests and AHP tool confirmations must route through the human decision seam; `allow_always` becomes a scoped Silk grant, not a blanket bypass.
- **Preserve Silk’s fail-closed semantics.** No answerer, timeout, cancellation or transport failure must deny, exactly as `DecisionSeam` does today.
- **Full transcripts are sensitive.** ACP `session/load` and AHP state need full content, while `event_sink` deliberately redacts it. Store full transcripts with explicit access control and retention, separate from the audit sink.
- **AHP multi-client answers need arbitration.** AHP’s “first valid confirmation wins” is a policy change from Silk’s “only the asking node/mirror may answer”. Decide and document which clients are authorised before exposing a session.

---

## 10. Bottom line

- **ACP (Agent Client Protocol)** is the right next step for Silk. It turns an already capable local agent runtime into something editors and other agents can drive, with a small adapter and no session-model rewrite.
- **AHP** is the right architecture for Weave’s multi-client agent future, but it is a state-model and host-ownership project, not a small adapter. Do it when Qt + GPUI + web/mobile genuinely need one shared live agent session.
- **IBM’s Agent Communication Protocol** is not the same thing and is archived; use **A2A** for cross-vendor task delegation.
- **Weave’s control API already solves multi-client graph editing**; do not replace it with AHP. Use AHP only for agent sessions.
- **For the Rust switch**, ACP/AHP process boundaries are an escape hatch: Silk’s Qt-free runtime can run as an external agent process while Rust owns the UI and engine.

The layered target is:

```text
UI clients (Qt, GPUI, web, mobile, editor)
        │
        ├── Weave control API  → graph edits, undo, graph events
        │
        └── AHP host           → shared agent session state, replay, permissions
                  │
                  └── ACP agent/client, or Silk's native AgentLoop → agent runtime
```

For Silk specifically: **build the ACP edge first**. Design the session store and event mapping so an AHP host can be added later without moving the agent loop a second time.

---

## Appendix: primary references

### Local code

- [`weave/plugins/silk/functions/agent_loop.py`](../weave/plugins/silk/functions/agent_loop.py)
- [`weave/plugins/silk/functions/run_control.py`](../weave/plugins/silk/functions/run_control.py)
- [`weave/plugins/silk/functions/decision_seam.py`](../weave/plugins/silk/functions/decision_seam.py)
- [`weave/plugins/silk/functions/decision_registry.py`](../weave/plugins/silk/functions/decision_registry.py)
- [`weave/plugins/silk/functions/stream_events.py`](../weave/plugins/silk/functions/stream_events.py)
- [`weave/plugins/silk/functions/event_sink.py`](../weave/plugins/silk/functions/event_sink.py)
- [`weave/plugins/silk/functions/messaging.py`](../weave/plugins/silk/functions/messaging.py)
- [`weave/plugins/silk/functions/control_seam.py`](../weave/plugins/silk/functions/control_seam.py)
- [`weave/plugins/silk/functions/mcp_session.py`](../weave/plugins/silk/functions/mcp_session.py)
- [`weave/plugins/silk/nodes/agent.py`](../weave/plugins/silk/nodes/agent.py)
- [`weave/plugins/silk/nodes/chat_display.py`](../weave/plugins/silk/nodes/chat_display.py)
- [`weave/plugins/silk/weave-plugin.toml`](../weave/plugins/silk/weave-plugin.toml)
- [`rust/crates/weave-control/src/lib.rs`](../rust/crates/weave-control/src/lib.rs)
- [`rust/crates/weave-control/src/server.rs`](../rust/crates/weave-control/src/server.rs)
- [`rust/crates/weave-control/src/native_plugins.rs`](../rust/crates/weave-control/src/native_plugins.rs)
- [`rust/crates/weave-provider/src/lib.rs`](../rust/crates/weave-provider/src/lib.rs)

### Silk documentation

- [`weave/plugins/silk/docs/architecture/01-layers.md`](../weave/plugins/silk/docs/architecture/01-layers.md)
- [`weave/plugins/silk/docs/architecture/04-agent-loop.md`](../weave/plugins/silk/docs/architecture/04-agent-loop.md)
- [`weave/plugins/silk/docs/architecture/05-lifecycle-and-failure-semantics.md`](../weave/plugins/silk/docs/architecture/05-lifecycle-and-failure-semantics.md)
- [`weave/plugins/silk/docs/architecture/12-multi-agent.md`](../weave/plugins/silk/docs/architecture/12-multi-agent.md)
- [`weave/plugins/silk/docs/architecture/15-event-streams.md`](../weave/plugins/silk/docs/architecture/15-event-streams.md)
- [`weave/plugins/silk/docs/architecture/16-thread-model.md`](../weave/plugins/silk/docs/architecture/16-thread-model.md)
- [`weave/plugins/silk/docs/OPEN_TOPICS.md`](../weave/plugins/silk/docs/OPEN_TOPICS.md)
- [`weave/plugins/silk/docs/DESIGN_SPEC_DRAFT.md`](../weave/plugins/silk/docs/DESIGN_SPEC_DRAFT.md)

### External protocols

- ACP: [introduction](https://agentclientprotocol.com/get-started/introduction), [architecture](https://agentclientprotocol.com/get-started/architecture), [session setup](https://agentclientprotocol.com/protocol/v1/session-setup), [tool calls and permissions](https://agentclientprotocol.com/protocol/v1/tool-calls), [related protocols](https://agentclientprotocol.com/get-started/related-protocols)
- ACP Rust crate: [agent-client-protocol](https://crates.io/crates/agent-client-protocol)
- AHP: [doctrine](https://microsoft.github.io/agent-host-protocol/guide/doctrine), [what is AHP](https://microsoft.github.io/agent-host-protocol/guide/what-is-ahp.html), [AHP and ACP](https://microsoft.github.io/agent-host-protocol/guide/ahp-and-acp.html), [actions](https://microsoft.github.io/agent-host-protocol/guide/actions.html), [getting started](https://microsoft.github.io/agent-host-protocol/guide/getting-started.html), [transport](https://microsoft.github.io/agent-host-protocol/specification/transport.html), [lifecycle](https://microsoft.github.io/agent-host-protocol/specification/lifecycle.html)
- AHP-ACP gateway: [formulahendry/ahp-acp-gateway](https://github.com/formulahendry/ahp-acp-gateway)
- A2A: [specification](https://a2a-protocol.org/latest/specification/)
- IBM ACP / A2A merger: [ACP joins A2A under the Linux Foundation](https://lfaidata.foundation/communityblog/2025/08/29/acp-joins-forces-with-a2a-under-the-linux-foundations-lf-ai-data/)
