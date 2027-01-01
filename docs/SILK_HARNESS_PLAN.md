# Silk in Weave: making the agent harness reliable and pleasant

Status: proposal, 2026-12-31. Nothing in phases 1 to 7 is started. Questions are in section 7.

**In short:** the parts are good, the joints are weak. Silk runs agents well and Weave draws
well, but what passes between them gets lost, arrives late or is shown raw. This plan first
builds a test of the whole chain, then makes delivery reliable, then completes the
conversation, and only then polishes panels and nodes.

**Read with:** [SILK_RUST_PLAN.md](SILK_RUST_PLAN.md) (Silk itself),
[OKFGRAPH_SESSION_AND_PLUGIN_PLAN.md](OKFGRAPH_SESSION_AND_PLUGIN_PLAN.md) §7 to §9 (how the two
connect), `crates/weave-contracts/contracts/weave-agent-ui/1.0-draft/contract.md` (the panels'
contract), and Silk's `docs/POST_SPEC_PLANNING.md` (model pool, agents that edit graphs).

How sure each finding is:

| Mark | Meaning |
|---|---|
| **Seen** | Happened in a test run |
| **Read** | Follows from the code; not reproduced yet. Phase 1 or the phase that fixes it starts with a failing test |

Sizes: **S** one place, **M** several files in one repo, **L** both repos or a contract change.

---

## 1. Goals

1. What an agent does is always visible: which one, what it is doing, what it waits for.
2. A question reaches the person at once, with enough to decide on.
3. A message goes to the agent the person meant.
4. Nothing an agent does can freeze the window.
5. A failure says so, where it happened, in words that help.
6. The same workflow behaves the same with one agent, with a team, and after reopening the graph.

**Not in this plan:** several model servers at once (POST_SPEC_PLANNING A1), agents that change
Silk or Weave (B3), new agent patterns, a chat window outside Weave, other plugins' panels.

---

## 2. Where we are

### 2.1 How it is connected today

```text
 Weave window (one thread, polls every 25 ms)
   |  graph.start: moves the graph on, answers what plugins ask
   |  draws nodes; drawing an agent's body also feeds the panels      <- weak joint 1
   |  panels: Transcript, Prompt, Decisions, Run queue
   |      calls: history.page, prompt.submit, decision.list, run.list ...
   |
 weave-node 2.0 (frames over a pipe)
   |  display / stream / progress / pulse, tagged with the node       <- weak joint 2
   |
 Silk plugin (one process for all Silk nodes)
      agents: own runs         18 listed slow kinds: own thread       <- weak joint 3
      everything else: on the one line Weave waits on
      run registry, decision registry, grants, session database
```

### 2.2 What is already good and stays

- Agents run beside the graph; text is bundled to about 30 updates a second.
- Every way of not answering a question counts as "no".
- Only the person can grant rights, and only in the window.
- The contract already has one live stream per agent (port `transcript`), the roles `user`,
  `assistant`, `system` and `tool`, previews as diff, and the 4 KiB rule for large content.
- Silk already has 24 named event types with run id and running number (`silk-wire/src/event.rs`).

So the "one event stream" is mostly there. **It is not used fully**, which is a smaller job than
inventing one.

### 2.3 Findings

| # | Finding | Sure | Phase |
|---|---|---|---|
| F1 | No automatic test runs Weave and the real Silk plugin together. Silk's `process.rs` tests the plugin alone; Weave's tests use a stand-in. | Read | 1 |
| F2 | The panels get their live data only when an agent's node body is drawn (`views.rs`, `AgentBodyRenderer::build`). An agent that is minimized or scrolled out of view may stop updating the Transcript. `observe_node`, made for this, has no caller. | Read | 2 |
| F3 | Prompt and Transcript follow the agent whose output moved last. With two running agents the target can change while the person types, so a message can reach the wrong agent. | Read | 2 |
| F4 | A question from a gate is not announced; the panel finds it by asking every second. `push_decisions_event`, made for this, has no caller. | Seen | 2 |
| F5 | A worker in a team can never ask. Its run gets no one to ask, so every call that needs approval is refused (`orchestrator.rs`, `run_child`). | Seen | 2 |
| F6 | A worker's run is named `delegate-<worker>`. The same worker cannot run twice at once: the second is refused with "already running". That also hits two teams with a worker of the same name. | Read | 2 |
| F7 | Whether a node may block Weave depends on a hand-kept list of 18 kinds (`silk-weave/src/kinds.rs`, `SLOW`). A new slow kind that is not listed freezes the window. | Read | 2 |
| F8 | Only text, tool calls and tool results reach the transcript. The person's messages, steering, plan steps, refusals, compaction, errors and the end of the run do not (`agent_ui.rs`, `entry_of`). | Seen | 3 |
| F9 | Entry ids are `ev<number>`, unique only within one run, and differ from the ids in the saved history. | Read | 3 |
| F10 | A question about writing a file shows only the names of the arguments. This is on purpose (`toolbox.rs`, `ask`), but nobody can judge a write that way. | Seen | 4 |
| F11 | Weave can pass live output to connected nodes (`on_stream`), but the plugin protocol has no message for it. So Chat Log, Hook Monitor, Plan Viewer and Task Hub get one summary at the end. | Read | 5 |
| F12 | The plan tools exist and are tested, but no agent ever gets them (`plan_tools` is only called in tests). | Read | 5 |
| F13 | 179 of 204 value controls have no label; 15 controls show raw `[x-silk...]` text. | Seen | 5 |
| F14 | A node that only lacks a wire turns red, like one that failed. | Seen | 5 |
| F15 | Nothing here was tried with a real model. | Seen | 1, 6 |
| F16 | Each history page reads the whole conversation from the database and cuts 50 entries out of it. | Read | 6 |
| F17 | Graph reads and edits by an agent run on the window's thread, at the next 25 ms poll. Calls to other plugins (Craie, Brocart) are already handed on and do not block. | Read | 6 |

F17 corrects an earlier remark: moving *all* plugin requests off the window's thread is not
needed. We measure first.

### 2.4 Done since this plan was written (2026-12-31, not committed yet)

- **F2 and F3:** the panels read every agent from the graph, on screen or not. Transcript and
  Prompt have a list of agents and a pin; a message being written stays with its agent.
- **Notes:** 23 Silk nodes have sections that open and close, and labels above their lists.
- **F8, in part:** the transcript shows what the person wrote and steered. Every entry has its
  time. Refusals, compaction, errors and plan steps still do not appear.
- **F13, in part:** all 15 raw `x-silk` controls are real controls now. Most controls still have
  no label.
- **P5 and P7, in part:** a closed tool call is one line; You and Agent have their own icon and
  look. Markdown in answers is still open.
- **Pictures and diagrams:** Mermaid is drawn in the transcript. Pictures (PNG, JPEG, GIF, WebP,
  SVG) can be attached, dropped and pasted into Prompt, and tools can answer with them. The
  message holds a reference; the bytes are a file in the project's `.silk/pictures`. A setting on the model
  nodes says whether the model gets them. Not covered: PDF and other files, and making a large
  picture smaller before it is sent.
- **Agent status:** the node says one thing in words (working, waiting for you, stopped with an
  error) and nothing when idle.
- **P8, in part:** 36 Silk nodes may use 2 to 4 lines for their status.
- **Found on the way:** no agent acts on the hooks chosen in a ToolSet (they are only saved);
  nothing read the presets, so they are gone; a message queued during a run was not sent when the
  run ended, and the first message to an agent with its own prompt ran that prompt instead. Both
  are fixed in Silk 0.7.3. The hooks belong to phase 5.

---

## 3. Target

```text
 Silk: one ordered list of entries per agent
        person's message | text | tool call + result | question + answer
        | plan step | note | end of run
              |                                  |
        live, on port `transcript`         saved, same ids
              |                                  |
 Weave: one store per window, fed by the poll for EVERY agent, drawn or not
              |
   Transcript | Prompt | Decisions | Run queue | node body   (only read the store)
```

Four rules follow from it:

- **R1** Drawing never feeds data. Panels read; the poll writes.
- **R2** Live and saved entries have the same id. Loading history never doubles or loses one.
- **R3** Whoever asks is named: agent, worker, node title. Never an id.
- **R4** A new Silk node is safe by default. Being quick is what has to be declared.

---

## 4. Proposals, with options

### P1. A test of the whole chain (F1, F15)

A test starts Weave's engine and control layer without a window, loads the **built** Silk plugin
and talks to the scripted model. The panels' state is driven through the same calls as in the app.

| Option | For | Against |
|---|---|---|
| **A. Test in Weave, plugin given by path** (recommended) | Tests what the user runs; the window's own code is included | Needs a built plugin; skipped with a clear note when there is none |
| B. Test in Silk, Weave as a dependency | Silk's CI builds the plugin anyway | Silk pins a released Weave, so it always tests the last one |
| C. Drive the real window with screenshots | Closest to the user | Slow, breaks easily, cannot run on GitHub |

With A, a small CI job in Weave downloads the released plugin named in `packaging/plugins.json`;
a second, manual one builds Silk's `main`. C stays as a tool for me before releases, not as a gate.

**The scripted model.** `examples/demo_model.py` is Python. For tests the script moves to Rust
(silk-core's `FakeEngine` format already exists in `silk-cli`), served over HTTP like a real
model, so that the network layer is tested too. The Python file stays for trying things out.

**Scenarios** (each one test, each under about ten seconds):

| # | Scenario | Must hold |
|---|---|---|
| T1 | First message to an agent that never ran | It answers; both messages are in the transcript |
| T2 | Follow-up while idle; while running (queue, steer, interrupt) | Right order, right agent |
| T3 | Tool that needs approval: allow, deny, always | Question within 200 ms; a "no" ends in a different path, not a loop |
| T4 | Stop, then force stop | Panels say stopped; the next message works |
| T5 | Team: two workers, one asks | Question names the worker; answer reaches it |
| T6 | Team: the same worker twice at once | Both run |
| T7 | Human Gate and Verify Gate, empty then filled | No question about nothing; one question later |
| T8 | Any waiting node while another is edited | An edit is answered within 100 ms |
| T9 | Plugin dies in the middle of a run | Node says so; the next run starts a new plugin |
| T10 | Model answers with an error, with nonsense, not at all | A clear message; no silent wait |
| T11 | Save, close and reopen during and after a run | Transcript complete, nothing doubled |
| T12 | Agent minimized or out of view | Transcript, Decisions and Run queue still update |
| T13 | Agent reads and edits the graph; calls Craie | Answered, with only the granted rights |

### P2. One live store, fed by the poll (F2, F3)

| Option | For | Against |
|---|---|---|
| **A. The window's poll writes the store for all agent nodes** (recommended) | One place, uses `observe_node` as it was meant; body and panels only read | The poll must hand over only new frames, not the whole list each time |
| B. Each panel asks Silk (`history.page`) every second | No live store at all | Slow text, much traffic, polling again |

**Which agent a panel shows** is separate:

| Option | Behaviour |
|---|---|
| A. As today | Last one to move |
| B. Follows the selected node | Simple, but clicking elsewhere changes the panel |
| **C. Agent list in the panel's header** (recommended) | Shows the chosen agent; selecting an agent node switches to it; a pin keeps it. Transcript and Prompt share the choice. **It never switches by itself while the Prompt holds text.** |

### P3. Questions that arrive (F4, F5, F6)

**Announcing.** Silk's decision registry already tells when it changes (`subscribe`).

| Option | For | Against |
|---|---|---|
| **A. One watcher in the Silk plugin** republishes the `decisions` display of the node that owns the question, for agents, gates and teams alike (recommended) | No protocol change | Only nodes with a live run can show it; today that is every node that can ask |
| B. New plugin-to-host message in weave-node 2.1 | Works without a run | Contract change in both repos |
| C. Keep asking every second | Done already | Late, and wasteful |

After A the one-second question becomes a safety net every 10 seconds.

**Workers.** `ToolCtx` gets the lead's `DecisionScope`; `run_child` passes
`scope.child(worker)`. The chain "Team Lead > Writer" already has a place in the card. The run is
registered under the lead's node, so the question belongs to a node the user can see.

What should a worker's question do by default?

| Option | Meaning |
|---|---|
| **A. Ask the person** (recommended) | Same rule as for a single agent |
| B. Setting on the Orchestrator: ask / refuse / as the lead may | More control, one more setting; can follow later |

**Run names.** `delegate-<lead's run>-<worker>-<number>`.

**Attention.** The Decisions tab shows a count and the node a mark. See Q4 for how loud.

### P4. Safe by default (F7)

| Option | For | Against |
|---|---|---|
| **A. Turn the list round:** a short list of quick kinds, all others run beside the line; a test demands that every kind is decided (recommended) | Small; a forgotten kind is slow to start, not a frozen window | Still a list |
| B. Start every compute beside the line; if it ends within 20 ms answer directly | No list | More moving parts in the most delicate place |
| C. A property in each node's declaration | Visible to other plugins | Contract change; the author can still be wrong |

### P5. The complete conversation (F8, F9)

New or changed entries. All fit the contract as it is, except where noted:

| Silk event | Entry |
|---|---|
| message sent, queued, steered | `user` message; queued ones look pending until used |
| `model.delta` | text of the current answer |
| `tool.call`, `tool.result` | one card, as now |
| `tool.denied` | the same card, marked refused, with the reason |
| `decision.request`, `decision.response` | card "waiting for you", then "allowed by you" (**new entry type**) |
| `plan.summary` | plan card with ticks (**new entry type**) |
| `worker.event` | one folded line per worker: name, state, last step |
| `compaction`, `model.switch`, `usage_limit`, `context.cleared` | one-line note |
| `error` | note in the error colour, with what to do |
| `run.finished` | closes the answer: no "still writing" look; time and tokens used |

`model.request`, `model.response`, `prefix.changed` and `cost.update` stay out; they belong to
the Hook Monitor.

**Ids:** `<run id>:<number>`, saved with the message, so live and saved are the same entry.

**New entry types** may be added to the contract while it is a draft; an older Weave draws its
generic fallback.

### P6. The decision card (F10)

| Option | The card shows | Remark |
|---|---|---|
| A. As today | argument names | Safe, useless |
| B. File path and size | "write NOTES.md, 1.2 KB, new file" | Better, still blind |
| **C. The change itself** (recommended) | path, new or changed, and the diff; commands in full; folded when long | Content goes to the card only: never into the event stream, logs or run files. Values a tool marks as secret stay hidden |

Built from a `preview` that each tool can offer, so a tool knows best how to show itself.
Writing tools give a diff, commands their text, everything else its arguments.

Also: title in words ("Write a file"), the agent's title instead of the id, how long it has been
waiting, a field for a reason with *Deny* (the contract has `note`), "Allow for this run"
(`allow_run` exists), and no *Always* on gates, where it means nothing.

### P7. The other panels

- **Transcript:** Markdown for answers; tool cards closed, with one readable line
  ("Read README.md, 71 bytes") and the raw data one click away; own messages set apart; stays at
  the end unless the person scrolled up, then a "new messages" button; no "Load older" when there
  is nothing older.
- **Prompt:** says who gets the message; plain words for the four modes with a short
  explanation; the queue visible and editable above the field (the contract has `remove` and
  `set_mode`); Stop only while running.
- **Run queue:** titles, not ids; workers under their lead; Stop only on running rows; the empty
  access table explains itself.
- **Agent node:** one status line instead of two; last sentence as plain text; Continue and
  Clear queue only where they do something. Today's own status rows of the node go.
- **All:** tabs that fit at default width; one empty text per panel that says what to do.

### P8. Nodes (F11 to F14)

- **Live output for connected nodes.** New message `on_stream` in weave-node 2.1, sent only to
  nodes that declare they read streams. Bundled per node like text, so a talkative agent
  cannot flood the line. Chat Log, Hook Monitor, Plan Viewer and Task Hub then work as designed.
  The alternative, feeding them inside Silk because all Silk nodes share a process, needs no
  contract change but bypasses the wires, so the picture would lie. Not recommended.
- **Plan tools.** The agent gets them when a plan is connected or the ToolSet offers them (Q8).
- **Labels:** written in the declarations for all 179 controls, checked by a lint rule so the
  number cannot grow again.
- **Raw controls:** `x-silk.preset` (5), `tool_tree` (4), `bands` (2), `hooks` (2),
  `model_picker` (1), `toolchains` (1). First choice: Lace's own dropdown and tree. Where that
  is not enough: a component described by the plugin (PLUGIN_COMPONENTS_PLAN).
- **"Not set up yet":** a calm state with one line on what is missing ("Connect a model"),
  apart from red. Best in Weave for all nodes, not just Silk's (Q9).
- **Icons** for the ten nodes without one. **Error texts** corrected ("File Permission node",
  "2-step").

### P9. Names and states in one place

The mix-ups `COMPUTING`/`computing` and `set:kind`/`kind` cost several bugs. Weave's node state
becomes a type instead of a text on the view side, and a node kind gets its own type that knows
its set. When a plugin loads, Weave reports a declared surface that no node of the set can use.

### P10. Real models (F15)

The scripted model proves the plumbing. A real one shows whether agents get along with Silk:
tool names and descriptions, prompt wording, long conversations, errors.

| Option | For | Against |
|---|---|---|
| **A. Local model through Silk's own loader** (recommended) | Free, private, also tests `08-local-model` and the model pool. The RTX 3090 (24 GB) can hold a mid-sized model | Slower; weaker than large services |
| B. Online service | Strong models; tests network limits | Costs money, needs a key, sends the demo project out |
| C. Both, A first | Complete | More work |

Measured per workflow, five runs each: finished or not, wrong tool calls, needless questions,
rounds, time to first word, what happened after an error. Results go into a table in this file.
These are observations, not a pass mark, and never part of CI.

---

## 5. Phases

Each phase ends in something you can try, and each is committed only after you said yes.

### Phase 0: land what is finished (S)

1. Remaining checks: Weave's structure check, `dev`, `m7`, dependency check; Silk's plugin tests.
2. Push the Weave fixes; release Silk 0.7.3; update the catalog.
3. Examples into the Silk repo with a relative project folder; ignore `demo-project/.silk`.
4. Check what the new Silk does in Weave 0.3.0 and, if it needs the new one, say so in the
   manifest (`weave = ">=..."`).

**Done when:** a fresh install of both runs workflows 01 to 07.

### Phase 1: the test bench (M)

1. Scripted model in Rust over HTTP.
2. Chain test with T1 to T4, T7 and T8: these should pass today and hold it in place.
3. T5, T6, T9 to T13 written and marked "known to fail" where they do. Every **Read** finding
   becomes **Seen** or is struck from this plan.
4. First round with a real model, workflows 02, 04 and 05 only. **Its results may change the
   order of what follows.**

**Done when:** one command runs all scenarios; CI runs them on every change to the connecting code.

### Phase 2: nothing gets lost (M, both repos)

1. P2: live store fed by the poll; agent choice in the header.
2. P3: watcher for questions; workers may ask; unique run names.
3. P4: quick list instead of slow list.
4. P9: types for state and kind; report at load.

**Done when:** T5, T6, T8 and T12 pass; two agents run at once and a half-typed message stays
with its agent.

### Phase 3: the complete conversation (L)

1. Contract: two entry types (decision, plan); ids described.
2. Silk: `entry_of` for all events of P5; the same ids in the saved history.
3. Weave: draws them; the end of a run closes the answer.

**Done when:** T1, T2 and T11 pass including order and ids; closing and reopening shows the same
transcript entry for entry.

### Phase 4: panels, look and feel (M)

1. Pictures of Transcript, decision card, Prompt, Run queue and agent node, light and dark, two
   variants each. **You choose before I build.**
2. P6 with previews from the tools.
3. P7.

**Done when:** you worked through 02, 04 and 05 and nothing got in your way.

### Phase 5: nodes (L)

1. Labels, icons, texts (Silk only; can run beside phase 3 or 4).
2. Raw controls.
3. "Not set up yet" in Weave.
4. weave-node 2.1 with `on_stream`; the four display nodes; plan tools; workflow 03 shows a
   living plan.

**Done when:** `00-all-nodes` shows no raw text, no missing label and no red node that merely
lacks a wire.

### Phase 6: load and real use (M)

1. Second round with real models, all workflows.
2. Measure: a conversation with 2,000 entries, ten agents at once, an agent with 200 graph
   edits, an hour's run (memory).
3. Repair only what the numbers show. Candidates: history pages read directly from the database
   (F16); a time limit per poll for agents' graph requests (F17).

**Proposed limits:** an edit answered within 100 ms, a question shown within 200 ms, no window
pause over 50 ms caused by an agent.

### Phase 7: later, own plans

Several model servers at once, agents proposing graphs, retry of a dead model server, forking a
conversation from the Transcript (Silk can already rewind and fork; no panel offers it).

### Order and releases

```text
0 land -> 1 bench -> 2 delivery -> 3 conversation -> 4 panels -> 6 load
                         \-> 5.1 labels, icons        \-> 5.2 to 5.4 nodes
```

Contract changes come first in Weave and are tagged; then Silk moves its pin to that tag and is
released; then Weave's catalog names the new Silk. To keep that to **two** rounds, phase 3's
entries go in one, and phase 5's weave-node 2.1 in the other. Phases 2 and 4 need none, except
that Silk 0.7.x and the matching Weave should come out together.

---

## 6. Risks

| Risk | What we do |
|---|---|
| Old Weave with new Silk, or the reverse | Contract only grows; unknown entries get the fallback; T-runs with the released counterpart |
| Content of files leaks through previews | Card only, held in memory; a test searches events, logs and run files for a marker text |
| Asking for workers makes teams tiresome | "Allow for this run" and grants cover the lead's workers; measured in phase 6 |
| Everything beside the line starts too many threads | Limit, and a test with 100 nodes |
| Scripted model hides real problems | Real models in phases 1 and 6 |
| Look and feel becomes endless | You pick from pictures first; each panel is one step |
| The chain test is fragile in CI | Fixed script, own port, no waiting by the clock: it waits for events with an upper limit |

---

## 7. Questions for you

Each has a suggestion; "as suggested" is a complete answer. **Q1 to Q3 are needed to start.**

| # | Question | Suggestion | Needed for |
|---|---|---|---|
| Q1 | May I land phase 0 (push Weave, release Silk 0.7.3, add the examples)? | Yes, after the remaining checks | 0 |
| Q2 | Which real model? A `.gguf` you have, one I choose and download, or an online service? | Local; tell me the file, or I suggest one and its size before downloading | 1 |
| Q3 | Chain test in the Weave repo with the plugin given by path? | Yes (P1, option A) | 1 |
| Q4 | How loud is a waiting question? Count on the tab / panel comes to the front / also a Windows notification when Weave is in the background | Count and mark always; to the front only if no other panel there is in use; notification as a setting, off | 2 |
| Q5 | Should workers in a team ask you, like single agents? | Yes | 2 |
| Q6 | Panels: agent list in the header plus following the selected node? | Yes (P2, option C) | 2 |
| Q7 | May the decision card show the full content of a file before it is written? | Yes, in the card only (P6, option C) | 4 |
| Q8 | When does an agent get plan tools? When a plan is wired / a tick in the ToolSet / always | When a plan is wired | 5 |
| Q9 | "Not set up yet" as a state for all Weave nodes, or Silk only? | All nodes | 5 |
| Q10 | Should a question wait forever? | Yes, and show how long; a limit per agent can follow | 3 |
| Q11 | Does the agent node keep live text, or only status and Stop? | Status, last sentence and Stop; the rest is in the Transcript | 4 |
| Q12 | Several agents: one Transcript that switches, or one per agent side by side? | One that switches; a second one by pinning | 4 |
| Q13 | Is phase 4 before phase 5 right, or do labels and raw controls bother you more? | Panels first, labels and icons in parallel | 4, 5 |

---

## 8. Where the work happens

| Part | Files |
|---|---|
| Chain test | `crates/weave-control/tests/` (new), scripted model shared from Silk's `silk-core/src/fake.rs` |
| Live store, agent choice | `crates/weave-agent-ui/src/views.rs`, `state.rs`; poll in `apps/weave-gpui/src/canvas_pane.rs` |
| Transcript | `crates/weave-agent-ui/src/transcript.rs`; Lace's transcript view if it needs a new card |
| Contract | `crates/weave-contracts/contracts/weave-agent-ui/`, later `weave-node/2.1` |
| Questions, workers | Silk: `silk-nodes/src/kinds/orchestrator.rs`, `silk-core/src/toolbox.rs`, `silk-runtime/src/decisions.rs` |
| Entries, watcher | Silk: `silk-weave/src/agent_ui.rs`, `service.rs`, `live.rs` |
| Quick kinds | Silk: `silk-weave/src/kinds.rs` |
| Labels, icons | Silk: `silk-nodes/declarations/*.json` |
| Live output to nodes | `crates/weave-provider/src/kernel.rs`, `process.rs`; Silk: `chat_display.rs`, `hook_monitor.rs`, `plan_viewer.rs`, `task_hub.rs` |
