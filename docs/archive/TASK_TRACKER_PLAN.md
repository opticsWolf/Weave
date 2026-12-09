> **Archive — Qt/Python era.** Retired with the PySide6 tree at tag `legacy-qt-v0.1`; kept as the design record of that tree, not as a guide to today's Rust tree (see [`README.md`](README.md)).

# Plan: Agent Task Planning & Tracking (silk)

**Date:** 2026-07-19
**Scope:** A first-class task/goal tracker the silk agent drives *itself* during a
run — goal setting, an evolving task/subtask tree, and a mandatory audit trail
when the agent changes course. Ships as silk tools (Phase 1) + a Plan Viewer node
with json/str output ports and an optional enforcement hook (Phase 2). **SQLite is
the store of record** (timestamps + full diff history + safe multi-agent sharing);
the plan is surfaced through the viewer and persisted either via a normal Write
node off its ports or by the store writing the rendered md/json directly.

---

## 1. Goals & non-goals

**Goals**
- The agent can **set a goal** and decompose it into a **task/subtask tree**.
- The agent may **expand, re-order, split, and re-scope** tasks *as it learns* —
  the plan is living, not frozen at t=0.
- The **four consequential mutations** — adding work, re-scoping/dropping a task,
  revising the goal/acceptance, and marking a task **done** — must carry a
  **rationale**. Plain progress (→ in_progress/blocked, notes) does not.
- **Full history**: every mutation is timestamped and replayable. A reviewer can
  reconstruct "what was the plan, when, and why did it change."
- **SQLite is the store of record** (atomic, concurrent, full timestamped diff
  history); `sqlite3` is stdlib — no new dependency. The plan surfaces through a
  **Plan Viewer node** with `plan_json`/`plan_text` **output ports**, and is
  persisted **either** by wiring a port into a normal Write node **or** by the
  store writing the same rendered md/json directly — your choice.
- **Multiple agents may share one plan.** Concurrent writers are safe from Phase 1
  via one `BEGIN IMMEDIATE` transaction + revision CAS + WAL; every op is
  attributed to its `actor`. A single agent is just the degenerate case —
  nothing assumes one writer. (Same-host sharing; distributed is out of scope.)

**Non-goals (v1)**
- No cross-run/global backlog of *many* plans (`plan_list`, resume-by-id). The
  store already keys by `plan_id`; the surface is deferred (see §11). Note this is
  distinct from *multiple agents on one plan*, which **is** in scope.
- No Gantt/scheduling/time-estimation math. Status + ordering only.
- Not a replacement for the node graph's own eval bookkeeping.
- No live merge UI for conflicting edits — conflicts surface as a retryable
  `conflict` result, not an interactive 3-way merge.

---

## 2. Where it fits (silk seams it plugs into)

| Concern | Existing seam | What we add |
|---|---|---|
| Agent-facing tools | `tools/*.py` with `attach_*(toolbox, sandbox)`, auto-discovered by `ToolLoader.sync/discover` (DI by name) | new `tools/task_tracker.py` → `attach_task_tools(toolbox, sandbox)` |
| Working directory | `FileToolSandbox.root_dir` | DB + projections at `<root>/<stem>.*` (fallback `.silk/plan/`) |
| Store handle on box | `toolbox._file_sandbox` convention | `toolbox._task_store` convention |
| Toolset rebuild | recipe replays `attacher(toolset, sandbox)` | attach signature already matches → survives `build_toolset` unchanged |
| Enforcement / audit | `HookRegistry` middleware `wrap_tool_execute`, events `before_run`/`after_run`, `after_tool_execute` | optional `TaskAuditHook` (catalog entry) |
| Viewer + graph output | `nodes/hook_monitor.py` streaming pattern + output ports | `nodes/plan_viewer.py` — displays + emits `plan_json`/`plan_text`/`plan_html` ports |
| Markdown → HTML display | — | `mordant.markdown_to_html` (user's parser) in the viewer; optional import, plain-text fallback |
| Persist to disk | any **normal Write node** consuming a json/str/html port | wire viewer port → Write node, *or* store direct-write |
| Chat log | `chat_display.py` tool-role rendering (already added) | plan mutations already render as tool turns — free |

The **storage core is Qt-free** (like `toolset_build.py`), so it unit-tests as
pure logic and never drags Qt into the tool path; the viewer node is the only
Qt/graph piece.

---

## 3. Data model (canonical = JSON)

The **SQLite DB is the source of truth** (§4); this JSON is the *logical* plan
document — the shape `load()` returns and what the `plan.json` projection
serializes. Markdown is a rendered projection too (regenerated on every write,
never hand-edited), so nothing hand-editable can diverge from the DB. One plan
document:

```jsonc
{
  "plan_id": "uuid",
  "created_at": "2026-07-19T10:00:00Z",
  "updated_at": "2026-07-19T10:42:11Z",
  "revision": 7,                       // monotonic; == number of applied ops
  "goal": {
    "text": "Add CSV export to the report node",
    "acceptance": ["exports UTF-8", "handles empty result set"],
    "original_text": "Add CSV export to the report node",   // frozen at creation
    "revised": false                   // true once goal.text != original_text
  },
  "tasks": [
    {
      "id": "t1",                      // short stable slug, unique within plan
      "title": "Wire an export() port",
      "status": "done",               // pending|in_progress|blocked|done|dropped
                                       //   → done only via task_complete (rationale)
                                       //   → dropped only via task_rescope (rationale)
      "parent": null,                  // subtask tree via parent pointer
      "order": 0,
      "note": "",                      // freeform progress note
      "created_at": "...", "updated_at": "...",
      "origin": "initial",             // initial | added   (added = expanded mid-run)
      "added_by": "agentA",            // actor attribution (who created it)
      "claimed_by": "agentB",          // optional soft ownership (see §4c)
      "done_by": "agentB"              // set when completed
    },
    { "id": "t2", "title": "Serialize rows", "status": "in_progress",
      "parent": null, "order": 1, "origin": "added", "added_by": "agentB" }
  ],
  "deviations": [                      // the "why we changed course" ledger
    { "at": "...", "actor": "agentA", "kind": "revise_goal|rescope_task|drop_task|change_acceptance",
      "target": "goal|t1", "from": {...}, "to": {...}, "rationale": "..." }
  ]
}
```

Design points:
- `goal.original_text` is **frozen** at creation. A goal edit updates `text`,
  flips `revised`, and appends a `deviations` entry — the original is never lost.
- `origin` on a task distinguishes *initial* decomposition from *expanded*
  work, so a reviewer sees how the plan grew.
- `status: dropped` (not delete) — removed work stays visible with its rationale.
- The `deviations` array is the human-readable "course-correction log" and is
  what the enforcement layer guarantees is populated.
- **`actor` is stamped server-side, never model-supplied.** The agent identity
  (`added_by`/`done_by`/`deviations[].actor`/journal `actor`) comes from the run
  context (`user_session`/toolbox), not a tool argument — so one agent can't
  spoof another's attribution. Absent an id it defaults to `"agent"`.

---

## 4. Storage — SQLite of record + rendered projections

**Decision (revised): skip the standalone file store; SQLite is the store of
record from Phase 1, with `plan.md`/`plan.json` written to the working directory
as best-effort human-readable projections.** Once "multiple agents share one plan"
became a Phase-1 requirement, a hand-rolled file store stopped being the simple
option: correct multi-writer file locking (cross-platform `msvcrt`/`fcntl`,
stale-lock timeouts), atomic multi-file updates, and hand-written CAS/replay are
*more* code and *more* bug surface than a SQLite transaction. SQLite gives
atomicity, durability, concurrency, and full-diff history natively — and `sqlite3`
is stdlib, so no new dependency. The `TaskStore` protocol stays, so a pure-file
backend remains possible later if ever wanted.

```python
class TaskStore(Protocol):
    def load(self) -> Plan | None: ...
    def apply(self, op: Op, *, actor: str, now: datetime,
              base_revision: int | None = None) -> Plan | Conflict:
        # One transaction: CAS on the current revision, insert the op row, bump
        # revision, then (best-effort, outside the txn) re-render md/json.
        # base_revision stale → Conflict(current_revision, plan), no write.
        ...
    def history(self, limit: int | None = None) -> list[Revision]: ...
```

**Key idea — the op *is* the diff.** Every change goes through a tool, so each
mutation is already a *semantic* operation (`add_task`, `complete_task`,
`revise_goal(rationale=...)`). We persist the op stream; we never *infer* a diff.
Textual/JSON diffs become a *derived view* computed on demand (`difflib` over the
rendered markdown, or a JSON-patch between two snapshots) — not the primary record.

### 4a. `SqliteTaskStore` — the store of record (Phase 1)

One DB file at the plan location (§4c). Shipped schema:

```sql
CREATE TABLE plan     (plan_id TEXT PK, created_at, updated_at, goal_text,
                       goal_original, goal_acceptance, revised INT,
                       revision INT);                       -- revision = CAS token
CREATE TABLE task     (plan_id, id TEXT, title, status, parent, ord INT, note,
                       origin, added_by, claimed_by, done_by, created_at, updated_at,
                       PRIMARY KEY (plan_id, id));
CREATE TABLE revision (id INTEGER PK AUTOINCREMENT, plan_id, at TEXT, actor TEXT,
                       op_kind TEXT, op_json TEXT, rationale TEXT);
CREATE TABLE deviation(revision_id INT PK, plan_id, kind, target, from_json,
                       to_json, actor, rationale, at TEXT);
```

Current state is **materialized** in `plan`/`task` (so `load()` is a plain read),
with the `revision` log as the append-only audit trail (`op_json` is the semantic
diff — the op *is* the diff) and `deviation` as the course-corrections ledger.
`history()` and the ledger are direct queries. *Deferred (Phase 1.5):* a
`patch_json` column + `snapshot` table for cheap `plan_at(revision)` time-travel;
the history is all recorded, only the replay/reconstruction is not built yet.

### 4b. Rendering & persistence — one renderer, composable output

A single **pure renderer** turns the current plan into a pair — a **JSON snapshot**
(dict) and a **markdown view** (str) — *this is "the output the viewer gets."*
Every consumer uses the same renderer, so all outputs are byte-identical: the
`plan_view` tool, the Plan Viewer node's output ports (§8), and the optional
direct-write. `<stem>.json` is the current snapshot for tooling; `<stem>.md` is the
glanceable view.

The markdown is emitted as **GFM tuned for the mordant renderer** (§8) so it looks
good both in a plain editor and rendered in the viewer:
- the task tree uses **GFM task-list items** (`- [x]` done, `- [ ]` open) →
  checkboxes when rendered;
- status/owner shown with **emoji shortcodes** (`:hourglass:`, `:no_entry:`,
  `:white_check_mark:`, `:bust_in_silhouette: agentB`);
- a **"Course corrections"** section lists the deviations (from→to + rationale);
- optionally a ` ```mermaid ` block for the subtask/dependency graph.
This is still plain markdown — greppable, git-diffable — that any tool reads; the
GFM/emoji/mermaid just light up when mordant renders it. The renderer is **Qt-free
and mordant-free** (it only produces the markdown string); mordant enters solely
at the viewer's *display* step (§8).

Persisting that snapshot is **your choice — two paths, not mutually exclusive**:

- **Direct-write (store-level, Phase 1).** A toggle on the tracker has the store
  write `<stem>.md`/`<stem>.json` next to the DB on each `apply` — best-effort,
  *outside* the transaction, failures logged not fatal (the DB stays correct; the
  file regenerates on the next apply). Working-dir files with zero graph wiring.
- **Via the viewer's ports (Phase 2).** The Plan Viewer node exposes the very same
  json and str on output ports; wire either into a **normal Write node** to persist
  wherever/however the graph wants (custom path, format, downstream transforms) —
  no built-in file writing involved.

The **DB is always the sole source of truth**; every file here (direct-written or
Write-node-written) is a projection, so nothing hand-editable can diverge from it,
and a failed projection write never corrupts state.

### 4c. Location & writability

**Resolving "the root".** The root may arrive as a single path or a list (silk's
permission structure carries both `root` and `roots`; `sandbox.root_dir` is the
singular form). Normalize the simple way: **always use the first path** —
`roots[0]` if a non-empty list is given, else the single `root` — as the one
anchor. Additional roots don't each get a plan; one plan, one location.

**Root by default, `.silk/plan/` fallback, unique stem.** The DB + projections
live in the working root (`<stem>.db`, `<stem>.md`, `<stem>.json`) via the store's
**own IO**, outside the sandbox *content* policy, so tracking works under a
read-only project *grant*. Stem `plan-<UTC-compact>-<short_id>` keeps concurrent
plans from colliding. Agents (and a second store instance) find the active plan by
the newest `plan-*.db` across the candidate dirs — which is what lets several
agents share one plan without a separate pointer file.

**Writability lifecycle:**
1. **At creation (shipped)** — probe the root; writable → DB in the root, else in
   `.silk/plan/`. Projection writes are best-effort and never fatal.
2. **On write (shipped)** — SQLite opening/committing on the DB *is* the check.
3. **If the DB goes read-only mid-run (deferred, Phase 1.5)** — migrate the single
   `.db` (+ projections) to `.silk/plan/` and continue. One file to move, history
   intact. Not yet implemented; the creation-time fallback covers the common case.

### 4d. Concurrency — multiple agents on one plan (native)

`apply` is **one `BEGIN IMMEDIATE` transaction**:
1. **CAS.** `UPDATE plan SET revision=:new WHERE plan_id=:p AND revision=:base`.
   Zero rows changed → someone else advanced it; the store **rebases the op onto
   the fresh state if it doesn't collide** (adds, different-task completes) and
   retries, or returns `Conflict(current_revision, plan)` on a real collision
   (same task, or the goal).
2. **Append.** Insert the `revision` row (and a `deviation` row for the two
   deviation ops) in the same transaction — atomic with the CAS.
3. **Retry.** The tool wrapper reloads and re-attempts a bounded number of times;
   a persistent conflict surfaces to the model as a `conflict` result naming the
   other actor and the colliding target — never a silent lost update.

WAL mode lets readers (`plan_view`, the viewer node) run without blocking writers.
SQLite's own locking replaces the entire cross-platform lockfile/stale-timeout
dance. Soft ownership (`claimed_by`, set by an optional `task_claim(id)` tool) is
*advisory* — it lets agents divide work and the viewer show who's on what, but a
`Conflict` is the only real gate.

*Note — one host.* SQLite's locking is correct for multiple threads/processes on
the **same machine** sharing the DB file (the silk multi-agent case). Agents on
*different* hosts over a network share are out of scope for either backend.

---

## 5. Agent-facing tools (`tools/task_tracker.py`)

Same shape as the file tools: pydantic `args_model`, structured response,
`replaces=[]`/`procedure=...`, `db_pool, user_session` injected first. All are
`category="planning"`, `risk="low"`. The store is fetched via
`_get_store(toolbox)` (mirrors `_get_sandbox`); the **`actor` is read from the
injected `user_session`/toolbox — never a tool argument** (§3), and the wrapper
handles the CAS retry/`conflict` surfacing (§4c) so tools stay simple.

`rationale` is **required on the four consequential mutations — adds, rescopes,
goal-edits, and marking a task done** — and *not* on plain progress (moving to
in_progress/blocked, notes, typo fixes) or reads. Requiring it on those four is
what keeps the audit meaningful without narrating every status tick.

Enforcing "done needs a reason" **at the schema level** (rather than a
conditionally-required field, which pydantic models awkwardly) is why completion
gets its **own tool**: `task_complete(id, rationale)`. `task_update` therefore
**refuses `status="done"`** and points the model at `task_complete`.

| Tool | Purpose | `rationale` |
|---|---|---|
| `plan_start(goal, acceptance=[], tasks=[])` | Create the plan + initial decomposition. Errors if a plan already exists. The goal text *is* the founding intent. | — |
| `plan_view(section="all")` | Return current plan (json + rendered md). Read-only. | — |
| `plan_history(limit=20)` | Return the deviation ledger + recent journal ops (timestamps, rationales). Read-only. | — |
| `task_add(title, parent=None, note="", rationale)` | **Expand** the plan with new in-goal work. `origin="added"`. | **Yes** |
| `task_update(id, status=None, title=None, note=None)` | Plain progress: → in_progress/blocked/pending, notes, typo-level title tweaks. **Rejects `status="done"`** (use `task_complete`). | No |
| `task_complete(id, rationale)` | Mark a task **done/finished** — the completion justification (e.g. "export verified against empty result set"). | **Yes** |
| `task_rescope(id, new_title=None, new_status="dropped"/..., rationale)` | **Deviation**: drop/re-scope an existing task, or change what it means. Appends a `deviations` entry. | **Yes** |
| `goal_revise(new_text=None, acceptance_add=[], acceptance_remove=[], rationale)` | **Deviation**: change the goal or acceptance criteria. Appends a `deviations` entry. | **Yes** |
| `task_claim(id)` *(optional, multi-agent)* | Advisory soft-ownership: set `claimed_by=<actor>` so agents divide work; never hard-locks (§4c). | No |

**The discipline is structural, not a convention the model must remember:**
`rationale` is a required, min-length pydantic field on each of the four
consequential tools, so the model literally cannot add work, re-scope, revise the
goal, or **declare something done** without stating why; an empty/whitespace value
is rejected at validation with a message asking it to justify the change. The two
deviation tools additionally append to the `deviations` ledger (before/after +
reason), while adds and completions carry their reason on the journal line. Plain
status/note progress stays frictionless.

---

## 6. Deviation-rationale enforcement — two layers

1. **Schema layer (always on).** The four consequential tools — `task_add`,
   `task_complete`, `task_rescope`, `goal_revise` — require `rationale`;
   validation rejects blanks. This is the primary guarantee and needs no hook.
2. **Audit/enforcement hook (optional, §7).** Belt-and-suspenders: auto-stamp
   every mutation into the journal with a server-side timestamp (so the trail
   can't be skipped), and optionally *nudge* when a rationale is trivial or the
   plan drifts.

---

## 7. Optional hook — `TaskAuditHook`

A hook-catalog entry (so it's selectable in the Hook Select widget, like the
existing catalog hooks) wrapping `wrap_tool_execute` + `after_run`:

- **`wrap_tool_execute`**: when the wrapped tool is a plan mutation, record the
  outcome (op, resulting revision, timestamp) — the authoritative audit line,
  independent of the model. Non-plan tools pass straight through
  (`await handler(...)`). Uses the index-based chain that already supports a
  middleware calling `handler` and post-processing.
- **`after_run`**: emit a compact `plan_summary` event (goal, % tasks done, count
  of deviations this run) onto the stream — consumable by the Plan Viewer node and
  the chat log, mirroring how `tool_events` already flows.
- **Optional strict mode**: if the model tries `goal_revise`/`task_rescope` with
  a rationale that fails a triviality check (e.g. `"n/a"`, `"because"`), the hook
  returns a corrective tool result asking for a real justification instead of
  applying it — reusing the reflection-nudge pattern rather than hard-failing.

The hook is **optional**: with it off, the schema layer still guarantees a
rationale exists for every deviation; the hook adds the tamper-resistant timestamp
trail and drift nudges.

---

## 8. Plan Viewer node — `nodes/plan_viewer.py`

The display **and** graph-composition surface (this supersedes the passive
"monitor" idea). Built like `hook_monitor.py` — overrides
`on_upstream_stream("event", …)` to consume `plan_summary`/mutation events — but
adds **output ports** so the plan is a first-class graph value:

- **`plan_json`** — the current plan as a JSON dict (the §4b json snapshot).
- **`plan_text`** — the rendered markdown view (the §4b str).
- **`plan_html`** *(optional)* — the mordant-rendered HTML (see below), for a Write
  node that wants a ready-to-serve document.
- **(passthrough)** the event stream, so a downstream monitor/Write chain can follow.

**Display via mordant.** The node renders its markdown view to HTML with the
user's own [`mordant`](https://pypi.org/project/mordant/) parser and shows it in a
`QTextBrowser` (rich-text):

```python
html = mordant.markdown_to_html(
    plan_md,
    highlighting_mode="Attribute",   # inline style= survives Qt's limited CSS
    highlighting_theme="InspiredGitHub",
)
self._view.setHtml(html)
```

This drives the whole design of the §4b markdown so mordant renders it richly:
- **GFM task lists** (`- [x] done`, `- [ ] pending`) → real checkboxes per task.
- **Emoji shortcodes** for status/owner glyphs (`:hourglass:` in_progress,
  `:no_entry:` blocked, `:white_check_mark:` done) — mordant expands them.
- an **optional `mermaid` block** rendering the subtask/dependency tree as a graph
  (mordant supports ` ```mermaid ` ), toggleable in the node.
`highlighting_mode="Attribute"` matters: it inlines `style=` rather than emitting
CSS classes, which `QTextBrowser` won't resolve.

**Optional normalization.** The store may pass its emitted `<stem>.md` through
`mordant.fix()` once so the on-disk projection is lint-clean, consistent markdown
(the auto-fixed output), without hand-tuning the renderer.

**Dependency & fallback.** `mordant` is a third-party package (the repo runs in
place with no manifest, so: `pip install mordant`). It's needed **only by the
viewer node** — the Phase-1 store/tools core stays stdlib-only. The import is
guarded: if mordant is absent the node degrades to showing the raw markdown as
plain text (and `plan_html` emits `None`), so a missing optional dep never breaks
the graph.

On each event it pulls the latest committed snapshot from the store through the
one renderer (§4b), so the ports always reflect the current revision. Wire
`plan_json`/`plan_text`/`plan_html` into a **normal Write node** to persist on the
graph's terms — or leave them unconnected and rely on the store's direct-write
(§4b); either way the bytes match what the viewer shows. Reads only; zero effect
on the plan; reuses the streaming-preview conventions so it never triggers
`compute()` churn (the eval-loop lesson from the permission node).

---

## 9. Testing strategy

- **`test_task_store.py`** (Qt-free, fast): create → add → update → complete →
  rescope → revise_goal against a `SqliteTaskStore` on a temp DB; assert `revision`
  monotonicity, `revision`/`deviation` rows match the ops, `history()` and
  `plan_at(n)` reconstruct correctly, and the **`plan.md`/`plan.json` projections
  match the DB** after each apply. A projection-write failure (dir made read-only)
  leaves the DB correct and is recovered on the next apply.
- **`test_task_tools.py`** (Qt-free): drive the registered tools against a temp
  sandbox. Assert the four consequential tools (`task_add`, `task_complete`,
  `task_rescope`, `goal_revise`) **reject a blank rationale**; the deviation pair
  **populates `deviations`**; `task_update` **refuses `status="done"`** (points to
  `task_complete`) and needs no rationale for plain progress; `plan_start` twice
  errors.
- **`test_task_concurrency.py`** (Qt-free): two stores over the **same** DB
  interleave writes — assert no lost updates (final revision == total ops), rows
  correctly attributed per `actor`, non-colliding ops (adds / different-task
  completes) both land, and a colliding pair (same task, or the goal) yields
  exactly one `Conflict` that the retry resolves. A threaded stress variant hammers
  `apply` (WAL mode) to prove the transaction/CAS holds under contention.
- **`test_task_audit_hook.py`**: mutation through the hook writes an audit line
  with a timestamp; non-plan tools pass through untouched; strict-mode rejects a
  trivial rationale.
- **`test_plan_viewer`** (Phase 2, subprocess-isolated per
  `QT_TEST_SEGFAULT_FINDINGS.md`): feeding mutation events updates the display and
  the **`plan_json`/`plan_text`/`plan_html` output ports reflect the latest
  revision**; the emitted json/str equal the store's renderer output *and* a store
  direct-write of the same revision (byte-identical), proving the two persistence
  paths agree. A mordant-absent variant asserts the plain-text fallback (node
  still works, `plan_html` is `None`). `plan_html == mordant.markdown_to_html(
  plan_text, highlighting_mode="Attribute")` when mordant is present.

---

## 10. Key decisions (calling them out, not burying them)

1. **SQLite of record; output is a composable projection.** The DB is
   authoritative (atomic, concurrent, full history); we skip the standalone file
   store — with multi-writer concurrency required, a hand-rolled locked file store
   is more code and more bug surface than a SQLite transaction (§4). One pure
   renderer produces the json/str "viewer output," surfaced on the Plan Viewer
   node's ports and persisted **either** via a normal Write node **or** the store's
   direct-write — both byte-identical (§4b/§8). The `TaskStore` protocol keeps a
   pure-file backend possible.
2. **The op-stream is the diff.** We don't diff text to record history; we log
   semantic ops (+ `patch_json`) and *derive* text diffs. The audit reads in plain
   English.
3. **Root by default, `.silk/plan/` fallback, unique stem.** DB + projections live
   in the working-directory root (first of `roots`/`root`), falling back to
   `<root>/.silk/plan/` only if the root isn't writable — via the store's own IO,
   outside the sandbox content policy, so tracking survives a read-only project
   grant. Stem `plan-<UTC>-<short_id>` avoids collisions; migration moves one
   `.db`, not a file trio.
4. **Multiple agents may share one plan** — concurrency-safe from Phase 1 via one
   `BEGIN IMMEDIATE` txn + revision CAS + WAL (§4d), every op attributed to its
   `actor`. What's deferred is a backlog of *many* plans (`plan_list`/resume), not
   multi-writer. Same-host only. A `.silk/current-plan` pointer names the active
   stem.
5. **Rationale required on the four consequential mutations** — adds, rescopes,
   goal-edits, and **marking a task done** (`task_complete`, a dedicated tool so
   the requirement is schema-enforced). Plain progress (→ in_progress/blocked,
   notes, typo fixes via `task_update`) stays friction-free. The
   additive/deviation split still only classifies the *ledger entry*.
6. **mordant renders the viewer.** The markdown view is emitted as GFM (task-list
   checkboxes, emoji, optional mermaid) and displayed via the user's `mordant`
   parser → HTML (`highlighting_mode="Attribute"` for Qt). It's a **viewer-only,
   optional** dependency with a plain-text fallback; the store/tools core stays
   stdlib-only. mordant never touches the source of truth — only the display and
   the optional `plan_html` port / lint-normalized `plan.md`.

---

## 11. Phased implementation

- **Phase 1 — SQLite store, renderer, tools, enforcement, concurrency (MVP). ✅ DONE.**
  Shipped:
  - `weave/plugins/silk/functions/task_store.py` — Plan/Task/Goal/Deviation model,
    `SqliteTaskStore` (materialized `plan`/`task` tables + append-only `revision`
    log + `deviation` ledger), the one pure renderer (`plan_to_json` /
    `render_markdown`, GFM task-lists + emoji shortcodes + course-corrections,
    ASCII-safe), `BEGIN IMMEDIATE` + WAL + busy-retry, per-op conflict semantics,
    root→`.silk/plan/` creation-time fallback, newest-`plan-*.db` shared-plan
    discovery, best-effort direct-write of `<stem>.md`/`<stem>.json`.
  - `weave/plugins/silk/functions/tools/task_tracker.py` — `attach_task_tools`
    (auto-discovered; absolute import so the ToolLoader can exec it), the 8 core
    tools + optional `task_claim`, required-`rationale` validators, conflicts
    surfaced as informational results (`error` stays null).
  - Tests (Qt-free): `tests/test_task_store.py`, `tests/test_task_tracker_tools.py`,
    `tests/test_task_concurrency.py` — **21 passing**; silk suite unaffected
    (77 + 22 green). ruff clean.
  - *Deferred to a Phase 1.5:* time-travel `plan_at(revision)` (replay/snapshots —
    the append-only history is present, reconstruction is not), per-revision
    `patch_json` / `snapshot` table (op_json is the semantic diff; textual/JSON
    diffs derived on demand), and **mid-run** writability migration (creation-time
    fallback ships; moving an already-open `.db` when the root goes read-only
    later does not yet).
- **Phase 2 — Plan Viewer node + optional hook. ✅ DONE.** Shipped:
  - `weave/plugins/silk/functions/plan_render.py` — Qt-free, mordant-**optional**
    `markdown_to_html` (`highlighting_mode="Attribute"`; returns `None` when
    mordant is absent).
  - `weave/plugins/silk/nodes/plan_viewer.py` — `SilkPlanViewerNode` (Display /
    Agents), mordant-rendered `MarkdownWidget` display with plain-markdown
    fallback, a Refresh button, and `plan_json` / `plan_text` / `plan_html` output
    ports. Three data paths: explicit `plan` dict, `event` stream (carrying a
    snapshot), or a `root` working-dir it loads the DB from. Uses the one renderer,
    so the ports equal the store's projections byte-for-byte.
  - `task_audit` hook added to the **catalog** (`hook_catalog.py`,
    `TaskAuditConfig`) — strict-mode `wrap_tool_execute` that bounces *trivial*
    rationales on the four consequential tools (the schema already rejects blank
    ones) + a timestamped audit log line.
  - Tests: `tests/test_plan_viewer.py` (subprocess-isolated Qt; root/dict/stream
    paths + mordant-absent fallback), `task_audit` cases in `tests/test_silk_hooks.py`,
    viewer added to the spawn guard. **All green**; node linter clean; `list-numbers`
    icon resolves.
- **Phase 2.5 — live auto-refresh. ✅ DONE.** The **Silk Agent** node gained a
  `plan_events` output: after each tool (and at run start) it calls
  `task_store.plan_changed_event(store, last_rev)` — which emits a `plan_summary`
  (snapshot) **only when the plan's revision advanced** (reads never bump it, so no
  spurious streams) — and `emit_stream`s it with `run_id`/`seq`. Wire
  `Silk Agent.plan_events` → `Plan Viewer.event` and the viewer refreshes live
  during a run. Bridge helper unit-tested (`test_plan_changed_event_dedups_by_revision`);
  the emit is a no-op when the toolset has no task store.
- **Phase 2.6 — user sign-off (human-in-the-loop). ✅ DONE.** Sign-off is a plan
  state the agent can *request* but only the user can *grant*; a configurable gate
  makes it unbypassable; the run pauses at a turn boundary and resumes via Exec.
  - *Store* — status `awaiting_signoff` + task fields (`signoff_summary/by/note`);
    `request_signoff(task_id, summary)` parks a task (agent actor);
    `sign_off(task_id, approved, by, note)` is **user-only** — approve → `done`
    (human as `done_by`/op actor), reject → `in_progress` + note;
    `pending_signoffs()` / `open_task_ids()` for the UI and the "final" mode.
  - *Configurable gate — a per-change-type policy, edited as a catalog hook.*
    `functions/signoff.py` `attach_signoff_gate(toolbox, sandbox, *, policy|mode)`
    is a `wrap_tool_execute` middleware with a store handle (so it parks the item
    itself; the model can't self-approve). The **policy** maps each change type —
    `add`, `complete`, `complete_final` (the plan-closing completion), `rescope`,
    `goal` — to a **level: `agent`** (self-sign, applies now) **or `human`**
    (parked for approval). Named `mode` presets (`auto`/`completions`/`final`/
    `strict`) expand to a policy; `custom` uses the per-type levels.
    - **Config home = the standard hook UI.** Sign-off is the **`signoff` catalog
      hook** (`hook_catalog.py`, `SignoffConfig` = preset + 5 per-type `Literal`
      fields). The ToolBox node's existing **Hooks** selector edits it via the
      shared `PydanticConfigDialog` — which gained **`Literal`/`Enum` → combo**
      support (generic, benefits any enum config). Because the gate needs the
      store, `attach_catalog_hooks` wires it specially (it has the toolbox); the
      catalog factory itself is inert. The old standalone "Sign-off" combo was
      removed; the **"Task Planning" checkbox** stays (it mounts the task tools +
      store into the recipe, which the gate depends on).
  - *Deviations — held and applied on approval.* `task_rescope` /
    `goal_revise` don't take effect at call time when set to `human`: the gate stores the
    intended change (a task's `signoff_action`, or the plan's `pending_goal`) and
    parks it; **`sign_off` applies it only on approval** (recording the deviation
    with the human as actor), so there's no redirect loop. `sign_off(task_id=…)`
    dispatches complete / rescope / goal (`task_id="goal"`).
  - *Turn-boundary pause* — the Agent node ends the run (`engine.request_stop()`)
    when a plan event shows an `awaiting_signoff` task **or a held `pending_goal`**.
  - *UI* — `nodes/signoff_node.py` `SilkSignOffNode`: lists parked tasks + summaries,
    Approve/Reject (+ by/note), calls `store.sign_off`, re-emits `plan_json`, and
    pulses a `signed` **Exec** output (wire → `Agent.run` to auto-continue).
  - *Agent tool* — `request_signoff(id, summary)` (required summary).
  - Tests: `tests/test_task_signoff.py` (gate modes), sign-off cases in
    `test_task_store.py` / `test_task_tracker_tools.py`, `tests/test_signoff_node.py`
    (subprocess Qt: approve/reject/refresh), `strict`-mode rescope/goal-hold cases
    in `test_task_signoff.py`, node added to the spawn guard. **134 green**; ruff +
    node linter clean.
- **Phase 3 (deferred) — cross-run backlog.** `plan_list`, resume a prior plan by
  id (the store already keys by `plan_id`; just a surface). Only if wanted.

**Suggested first PR = Phase 1** — Qt-free, no graph wiring, and it already
satisfies the whole ask (goal + living task tree + enforced rationale + full
timestamped diff history + working-dir md/json via direct-write + multi-agent).
The viewer/ports path lands in Phase 2 with the rest of the graph surface.

---

## 12. Decisions locked in

1. ✅ **SQLite of record from Phase 1** (skip the standalone file store). One
   renderer → json/str "viewer output," persisted via a **normal Write node** off
   the Plan Viewer's ports **or** the store's **direct-write** — your choice, both
   byte-identical. DB canonical, files greppable. (§4/§4b/§8)
2. ✅ **Op-stream is the diff**; `patch_json` per revision, text diffs derived. (§4)
3. ✅ **Root dir by default**, `.silk/plan/` fallback if not writable, **unique
   stem**; one `.db` to migrate. (§4c/§10.3)
4. ✅ **Multiple agents can share one plan** — native SQLite txn/CAS/WAL, same-host
   (§4d); a backlog of many plans is the deferred piece. (§10.4)
5. ✅ **Rationale on the four consequential mutations** — adds, rescopes,
   goal-edits, and marking a task **done** (dedicated `task_complete`); plain
   progress stays friction-free. (§5/§6)
6. ✅ **mordant renders the viewer** (user's parser, md→HTML) — GFM task-list
   checkboxes + emoji + optional mermaid; viewer-only optional dep with plain-text
   fallback; never touches the source of truth. (§8/§4b)

Still at defaults (no strong preference expressed — chosen, not blocking):
- **Hook default:** off / opt-in via Hook Select (Phase 2); the schema layer
  already guarantees a rationale without it.
- **Strictness:** schema-required rationale in Phase 1; the hook's triviality
  check ("n/a" bouncing) is an optional Phase-2 add-on.
- **"Deviation" scope:** dropping/re-scoping a task and goal/acceptance changes
  are deviations (go in the ledger); adds and completions carry a rationale on the
  journal line but aren't ledger deviations; plain status/note progress carries
  neither.
