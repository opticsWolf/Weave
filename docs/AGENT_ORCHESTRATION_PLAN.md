# Agent Orchestration & Clean A2A Communication

Status: **Phases A–E implemented** (2026-07-20).

The goal: let one **orchestrator** agent coordinate multiple **worker** agents,
with *clean* agent-to-agent (A2A) communication — self-describing hand-offs and a
durable, inspectable shared state — reusing the existing silk agent stack rather
than a parallel one.

---

## Where the framework already was

Two coordination mechanisms predate this work; the design builds on both.

1. **Static Exec chaining.** `SilkAgentNode` chains via graph edges
   (`response → user_prompt`, `done → run`). The "orchestrator" is the graph
   topology. Good for fixed pipelines; no dynamic routing, fan-out, loops, or
   conditional dispatch.
2. **The task-store blackboard.** `functions/task_store.py` already lets *multiple
   agents share one plan* (`task_claim`, WAL + `Conflict` concurrency), with a
   live `Plan Viewer`. A durable async A2A channel that already works.

Three code facts shaped the design:

- **`AgentLoop` is Qt-free.** The drive logic in `SilkAgentNode.compute` (build
  engine → build loop → iterate `loop.run()`) factors into a reusable runner.
- **`RoleBinding.activate` is a per-toolbox mutex** (`role.py`). Concurrent
  workers each need their *own* toolset instance — which `build_toolset` already
  gives them (it rebuilds the ToolBox per agent).
- **The model pool is one shared HTTP server** now. Concurrent sub-agent requests
  are safe — the server migration *unlocked* parallel delegation the old
  per-instance mutex pool couldn't do.

---

## Design

### Two complementary A2A channels

- **Synchronous request/reply** — the `delegate` tool (and the `AgentMessage`
  envelope): the orchestrator asks a worker to do a self-contained sub-task and
  gets its answer back, in a fresh isolated context.
- **Asynchronous shared state** — the task-store blackboard: the orchestrator
  keeps the plan with the ordinary `plan_*` / `task_*` tools; workers that share
  its sandbox root open the *same* SQLite plan file. The store's built-in
  multi-agent concurrency makes claim/complete from a worker safe with **no
  glue code** here.

### In-process sub-agents, not graph-node workers

The orchestrator is *just an agent with a `delegate` tool*. `delegate` runs the
worker as an in-process sub-agent (`run_subagent`) to completion. This reuses the
entire loop / toolset / role / hook / reflection stack and needs no graph
request/response plumbing. (Graph-node workers — pulsing `run` and awaiting
`done` — were rejected: awaiting across the Qt event loop from a worker thread is
deadlock-prone with no clean return value.)

### Integration with the plan + hook systems (deliberate, not bolted on)

Because `delegate` is an **ordinary tool**, it inherits three things for free:

- **Observable** — flows through `before/after_tool_execute`, so every delegation
  already appears on the Agent node's `tool_events` stream; the returned trace
  also names the worker's own tool calls.
- **Gate-able** — flows through the `wrap_tool_execute` middleware, so the
  sign-off gate (or any catalog hook) can require human approval before a
  delegation runs. A future `delegate` change-type in `signoff.py` is a natural
  extension (Phase E), needing no new interception point.
- **Composable with the plan tools** — the orchestrator calls `plan_start`,
  `task_add`, `delegate`, `task_complete` in sequence; the blackboard is the
  shared plan, delegation is the labor mechanism.

### Why `delegate` is synchronous

The ToolBox offloads sync tools via `asyncio.to_thread`. That gives the nested
`AgentLoop` (which itself calls `asyncio.run` for the worker's tool dispatch) a
clean event loop on its own thread. An **async** `delegate` would run on the
orchestrator's loop and raise "asyncio.run() from a running loop". Verified by
`test_delegate_to_worker_with_tools_nested_asyncio`.

### Recursion guard

Delegation depth is tracked on the ToolBox (`_delegation_depth`, *not* the shared
`user_session` dict), incremented onto the child toolset before each run. Default
`max_depth=1`: the orchestrator may call workers, but a worker that is itself an
orchestrator cannot recurse further.

---

## Components

| Module | Role |
|---|---|
| `functions/subagent.py` | `AgentSpec` (model + toolset + role + shared `usage_limits`), `SubagentResult`, `run_subagent()` (Qt-free runner), `compose_system_prompt()` (shared with the node) |
| `functions/messaging.py` | `AgentMessage` envelope — provenance, correlation threading, `to_dict`/`from_dict`, `reply()` |
| `functions/orchestrator.py` | `attach_orchestrator_tools(toolbox, *, workers, max_depth, gen_params, usage_limits)` → `list_workers` + `delegate` + `delegate_parallel`; `set_orchestrator_workers()` (live roster refresh); depth + cycle guards |
| `nodes/agent_spec.py` | `SilkAgentSpecNode` — bundles model+toolset+role into a named worker, chained on the `silk_agents` port |
| `nodes/orchestrator.py` | `SilkOrchestratorNode` — a `SilkAgentNode` that mounts the delegation tools on its toolset from a `workers` input |
| `nodes/silk_ports.py` | `agent_message` + `silk_agents` datatypes |
| `nodes/agent.py` | `inbox` / `outbox` `agent_message` ports on `SilkAgentNode` |

`compose_system_prompt` was extracted from `SilkAgentNode._compose_system_prompt`
so the node and the runner build identical prompts (the node now delegates to it).

`attach_orchestrator_tools` lives in `functions/`, **not** the auto-discovered
`tools/` dir: it requires a `workers` roster (runtime objects), which the
ToolLoader's by-name injection could not supply and would error on.

---

## Phasing

| Phase | Deliverable | State |
|---|---|---|
| **A** | `AgentMessage` envelope + `agent_message` datatype + Agent-node `inbox`/`outbox` ports | **done** |
| **B** | `run_subagent` Qt-free runner (+ prompt-composer dedup) | **done** |
| **C** | `delegate` / `list_workers` tools + depth guard | **done** |
| **D** | `SilkOrchestratorNode` + `silk_agents` datatype + `SilkAgentSpecNode` | **done** |
| **E** | `delegate_parallel`; shared usage-limit propagation; cycle detection | **done** |

### Phase D — as built
- `silk_agents` is a **chained list** datatype (like `toolchains`): each
  `SilkAgentSpecNode` takes the workers-so-far on `agents_in`, appends its own
  `(model, toolset, role, name, description)` bundle, and outputs the grown list
  on `agents`. Feed the final list into the orchestrator's `workers` input.
- `SilkOrchestratorNode` subclasses `SilkAgentNode`. Its only override:
  `compute` mounts (or, on re-run, refreshes via `set_orchestrator_workers`) the
  delegation tools on the connected toolset, then calls `super().compute` — the
  ordinary agent loop drives the rest. `DELEGATION_MAX_DEPTH = 2`.
- Live-config-on-the-toolbox (mirrors `_task_store`): roster/depth/gen-params/
  budget are ToolBox attributes the tools read at call time, so a re-run's roster
  is current without re-registering tools.
- Blackboard + live Plan Viewer are **inherited free**: the orchestrator is an
  Agent node, so it already has the task tools and emits `plan_events`; a shared
  plan just needs the workers' sandboxes rooted alongside it. (No orchestrator-
  specific plan wiring was needed.)

### Phase E — as built
- `delegate_parallel(assignments)` runs each sub-task on its own thread via a
  `ThreadPoolExecutor` (each `run_subagent` gets an isolated event loop; distinct
  worker toolsets ⇒ no `RoleBinding` clash). Capped at 8 per fan-out. Returns one
  `DelegateResult` per assignment, `ok` iff all succeeded.
- **Shared usage budget:** `AgentSpec.usage_limits` + a `usage_limits` param on
  `run_subagent` thread a single `UsageLimits` into every worker `GraphEngine`, so
  a fan-out respects one global cap.
- **Cycle detection:** each delegation carries a `_delegation_chain` on the child
  toolset; a worker already on the chain is refused. Combined with the depth cap,
  this bounds recursion even at `max_depth > 1`.
- **Delegation approval** is *not* a task-store sign-off change-type (delegation
  has no persistent task to park). It is instead covered by two existing,
  first-class mechanisms: the `delegate*` tools are `risk="medium"`, so a role's
  `max_risk="low"` blocks them (static gate); and they flow through
  `wrap_tool_execute`, so a hook can approve/deny per call (dynamic gate) — proven
  by `test_wrap_middleware_can_gate_delegate`.

---

## Tests

- `tests/test_agent_messaging.py` — envelope provenance / threading / round-trip.
- `tests/test_subagent.py` — pure chat, tool round through a real ToolBox, guard
  rails, `on_event`, RoleBinding release, prompt composition.
- `tests/test_orchestrator.py` — registration, `list_workers`, `delegate` happy
  path (incl. worker-with-tools nested asyncio), unknown worker, blank-task
  validation, depth guard, the two integration claims (observable via
  `before_tool_execute`, gate-able via `wrap_tool_execute`), plus Phase E:
  `delegate_parallel` (full + partial failure), cycle detection, shared usage
  budget propagation, live roster refresh.
- `tests/test_orchestrator_node.py` — subprocess Qt: the Agent Spec chain, the
  Orchestrator node delegating end-to-end with scripted fake models, graceful
  degradation without a toolset, and the Agent node's inbox→task / outbox reply.

Function tests are Qt-free; node tests are subprocess-isolated. 107 tests green
across the new suites and adjacent silk suites (agent-loop, role, toolset, hooks,
task tools, sign-off, plan viewer, node-spawn).

Respect the no-compat-shims and refactor-handover conventions.
