# Change Notes: bind_visibility → Node Auto-Resize Fix

**Date:** 2026-07-18
**Scope:** `weave/widgetcore/core.py`, `weave/node/geometry_mixin.py`, guidelines §7, `tests/test_visibility_resize.py`
**Symptom:** Silk Role node — checking "Allow All Tools" hides `checked_tools` / `max_risk` but the node keeps its full height; widgets below sit in dead space and bleed past the node edge.

---

## Diagnosis (what it was NOT)

An earlier analysis proposed that `minimumSizeHint()` "has no concept of `isVisible()`" and recommended visibility-aware size-hint recalculation plus removing `ToolTreeWidget.setMinimumHeight(140)`. Empirical probing disproved this:

- Qt layouts already exclude hidden children (`QWidgetItem::isEmpty()`): the WidgetCore hint drops 211 → 37 when the widgets hide; the tree's 140px min height does not leak while hidden.
- The resize chain (`_apply_visibility_rules` → `resume_content_notify(True)` → `notify_content_changed()` → `auto_resize()`) already exists, and the direct user-click path shrank the node correctly (631 → 461).

## Actual root causes (two)

1. **One-tick size-hint race + firewall dedup (programmatic writes).** On `apply_port_value("allow_all", True)` (presets, scripting), the re-fit ran synchronously inside the visibility change — but the proxy-root's size hint only settles one event-loop tick after `setVisible()`, so `auto_resize()` read the stale height. The later LayoutRequest was consumed by the `_last_size_hint` firewall without a corrective pass, leaving the node stale forever. (The user-click path won this race by event ordering.)
2. **Dropped notifications while minimized/animating.** `notify_content_changed()` early-returned (by design) while the node was minimized or its minimize animation was running — but the notification was discarded, and maximize restored the stale `_stored_height` without re-fitting.
3. **Latched proxy clamp (the visible overflow).** Even once the node height was correct, `NodeBody.update_layout` had already resized the `QGraphicsProxyWidget` *during* the visibility change — and `QGraphicsProxyWidget.resize()` clamps to its **cached** minimum-size hint, which refreshes one tick after children hide. So the proxy stayed at the old (larger) height while `_rect` was stored at the new (smaller) target. The `if self._rect == new_rect: return` guard then latched: the deferred `update_geometry` computed the same rect and early-returned, so the proxy never shrank and the embedded widget (hooks list) overflowed the node body. This is the symptom in the screenshot — height numbers were right, but the content bled past the edge.

## Fix

1. `WidgetCore._apply_visibility_rules` now re-arms the firewall (`_last_size_hint = None`) and schedules one extra `_flush_content_change` on the next event-loop tick, so `auto_resize()` runs once more against the settled hint (no-op when the synchronous pass was already correct).
2. `notify_content_changed()` queues instead of drops: the minimized/animating guard sets `_pending_content_notify`, and `_on_anim_finished` replays the notification once the node is expanded.
3. `NodeBody.update_layout`'s early-return guard now also requires `proxy.size()` to match the target rect, not just `_rect` equality. When the first (synchronous) resize was clamped, the follow-up `update_geometry` from fix (1) re-enters with a matching `_rect` but a mismatched proxy size, so it completes the shrink now that the hint has settled. No new timer/callback is introduced — the fix rides the already-deferred `update_geometry`, avoiding a use-after-free risk on the proxy during teardown.

No changes to size-hint computation, `get_content_min_size()`, or `ToolTreeWidget` — those were correct all along.

## Verification

- New regression `tests/test_visibility_resize.py` (subprocess-isolated, real `SilkRoleNode` in a scene) asserts, on all pathways, both height == required **and** `proxy.size() == intended rect` (the overflow check), plus a canvas-realistic case with a populated 17-tool catalog + inherited hooks. Pathways for `apply_port_value`, minimize-toggle, mid-animation, and the populated-overflow case all fail without this fix.
- Full suite: 156 tests pass. The suite retains a **pre-existing, unrelated** intermittent Qt teardown segfault (~1 in 5 runs) at the documented `interaction_harness.pump` / `test_widget_interaction` site — see `docs/archive/QT_TEST_SEGFAULT_FINDINGS.md`; no frames from the files changed here appear in the fault dumps.

## Note on a rejected approach

An earlier iteration fixed cause (3) with an explicit `QTimer.singleShot(0, self._reapply_proxy_size)` retry. That was **rejected**: the deferred callback dereferences `self._proxy` on a later tick, so a node destroyed in between (graph clear, undo, node delete) would touch a freed C++ object — a use-after-free feeding exactly the Qt access-violation class this repo already fights. The guard-only fix relies on the existing deferred `update_geometry` instead and holds no cross-tick proxy reference.

## Linter / guidelines impact

- **No new linter rules**: the bug was framework-internal — a node author following the guidelines could neither cause nor avoid it. The author-facing surface is already covered by **WV513** (`setVisible()` in `on_ui_change` → use `bind_visibility`) and **WV514** (`bind_visibility` port-name validation).
- Guidelines §7 now documents the auto-resize guarantee (all pathways, deferred re-fit, queued during minimize/animation), warns that raw `setVisible()` leaves the `QFormLayout` label behind, and tells authors not to call geometry APIs manually after visibility changes.
