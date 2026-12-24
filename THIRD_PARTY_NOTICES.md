# Third-party code in Weave's Rust crates

Weave is AGPL-3.0-only. The code below was ported from projects under
permissive licences, which are compatible with it. Each ported file names
its source in its header and carries an SPDX line for both licences.
Nothing here is a dependency; the projects were read, and the parts named
were adapted.

## node-graph-core 0.1.0 (Apache-2.0)

- Source: https://github.com/ignition-is-go/gpui-node-graph (crate
  `node-graph-core`, `src/subway.rs`), copyright its authors.
- In Weave: `crates/weave-view/src/subway.rs`, the orthogonal "subway" wire
  router, with its tests. The changes are listed in the file's header: local
  geometry types, two let chains and an `is_none_or` written out for Rust
  1.80.
- Licence: Apache License, Version 2.0, https://www.apache.org/licenses/LICENSE-2.0

## ferrum-flow 0.3.1 (Apache-2.0)

- Source: https://github.com/tu6ge/ferrum-flow,
  `src/plugins/layout/layered_dag.rs`, copyright tu6ge.
- In Weave: `crates/weave-view/src/arrange.rs`, the longest-path layered
  layout and its grid fallback for cycles, adapted to uids and `Layout`
  boxes. The changes are listed in the file's header.
- Licence: Apache License, Version 2.0, https://www.apache.org/licenses/LICENSE-2.0

## gpui-flow 0.1.0 and xyflow (MIT)

- Source: https://github.com/pacifio/gpui-flow, `src/edges/bezier.rs`,
  copyright (c) 2026 Adib; ported there from xyflow's `getBezierPath`,
  https://github.com/xyflow/xyflow, copyright (c) 2019-2025 webkid GmbH.
- In Weave: `crates/weave-view/src/geometry.rs`, `bezier`: the control-point
  rule for left-to-right wires, rewritten for Weave's `Point`.
- Licence: MIT.

  Permission is hereby granted, free of charge, to any person obtaining a
  copy of this software and associated documentation files (the
  "Software"), to deal in the Software without restriction, including
  without limitation the rights to use, copy, modify, merge, publish,
  distribute, sublicense, and/or sell copies of the Software, and to permit
  persons to whom the Software is furnished to do so, subject to the
  following conditions:

  The above copyright notice and this permission notice shall be included
  in all copies or substantial portions of the Software.

  THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
  OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
  MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
  NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
  DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
  OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
  USE OR OTHER DEALINGS IN THE SOFTWARE.

Ideas taken without code (snap guides, culling, copying a sub-graph, the
catalog a wire opens, port compatibility while wiring) are described in
`docs/P9_GPUI_KIT_AND_NODE_GRAPHS.md`.

## Tabler Icons (MIT)

- Source: https://tabler.io/icons, copyright The Tabler Authors; Weave's
  copies are in `weave/resources/` with their licence
  (`weave/resources/LICENSE.txt`).
- In Weave: `apps/weave-gpui` embeds `weave/resources/node_icons` (node
  header icons, by `build.rs`) and `weave/resources/minimap_icons` (the
  minimap's buttons), unchanged but for the stroke width set at run time.
- Not Tabler's: `plugin_icons`, `plugin_marks` and `app_icon` there are the
  project's own artwork (`tools/brand_icons.py`).
- Licence: MIT, https://github.com/tabler/tabler-icons/blob/main/LICENSE
