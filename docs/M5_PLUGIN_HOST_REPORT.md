# M5 plugin host verification

The design is in [M5_PLUGIN_HOST_DESIGN.md](M5_PLUGIN_HOST_DESIGN.md).
The implementation is on `opticsWolf/m5-plugin-host`. The branch uses
Craie, `craie.*`, and `craie-rpc` for the CodeRadar plugin.

## Implementation and commits

| Step | Commits | Implementation |
|---|---|---|
| Design | `f05575b` | Host, SDK, control, packaging, and lifetime boundaries. |
| a | `1c266b5` | weave-node 1.4 process spec, weave-plugin 1.2 schema, and weave-control 1.1 draft methods. Existing library, Wasm, and 1.3 process bindings remain available. |
| b, §7.1 | `2ea8930` | `weave-plugin/src/manifest.rs` validates service mode and literal process arguments. `weave-provider/src/process/service.rs` supervises one child and the provider reattaches nodes when a set is loaded again. |
| c, §7.2 | `536e73f`, `1792333` | `weave-provider/src/process/detached.rs` batches text at up to 30 flushes per second. The provider kernel hands over the engine's live handle and sends tagged cancellation. The Rust SDK can run a detached job. |
| d, §3.5 | `16ea97b`, `3a21de8` | `weave-provider/src/process/lifetime.rs` installs the Linux parent-death signal. Its Windows implementation creates the service inside the Job and uses silent breakaway for grandchildren. Process SDKs exit on EOF. |
| e, §7.4 | `05069df`, `32d0bd1` | The plugin host owns namespace claims. The provider keys services by full set and component id. The control server forwards calls in separate tasks. Rust, Python, and TypeScript SDKs accept RPC handlers independently of the ordinary request lane. |
| f, §7.3 | `1f7fd29`, `32d0bd1` | `weave-plugin/src/capability.rs` stores scoped grants. `weave-control/src/plugin_control.rs` checks scopes and the namespace allow-list, dispatches undoable edits, and forwards events and cancellation. |
| g, §7.5 | `0e7c634`, `32d0bd1` | `weave-plugin/src/provision.rs` checks pairings and installs digest-verified ZIP archives. `packaging/plugins.json` and its schema describe releases. The control API and `weave-control` CLI expose install and ensure. |
| h, §7.6 | `2f580c7` | `weave-plugin/src/ui.rs` binds declared kinds to the owning RPC namespace and reports the appropriate fallback. Manifest parsing refuses unsupported contract majors. |

## §7.7 acceptance

| Requirement | Evidence |
|---|---|
| Contract text and 1.3 interoperability | `revisions::one_four_adds_only_a_process_binding`, the control contract table tests, and `native::a_child_process_computes_and_a_crash_takes_only_itself_down`. The C header tests also pass. |
| Service load, restart, and unload | `service::service_restarts_and_unloaded_nodes_reattach_to_the_new_process` checks PID sharing, state recovery after a crash, compute refusal after unload, and reattachment. The service argument tests cover literal strings and rejected declarations. |
| Detached stream and interruption | `service::service_streams_ten_thousand_deltas_byte_for_byte_and_interrupts_lost_runs` compares all 10,000 deltas as bytes, tests completion and pulse, observes interruption after process death, and confirms tagged cancellation. `process::detached::tests::text_flush_respects_the_interval_even_at_completion` checks the flush interval with a synthetic clock. |
| Control edit and concurrent slow call | `plugin_control::plugin_edits_are_undoable_and_a_slow_cross_plugin_query_keeps_traffic_flowing` adds a node through the child pipe and undoes it. It checks Silk's namespace, a detached text delta, and a document edit event during a Craie call. It observes `rpc_cancel` at Craie and allows a second call to complete its five-second hold. |
| RPC ownership and routing | `service::service_rpc_replies_out_of_order_and_receives_cancellation`, `service::a_second_rpc_namespace_claim_is_refused`, and `service::service_components_with_the_same_short_id_keep_their_own_namespace_endpoint`. The Python and TypeScript worker tests also hold a control request while a second RPC answers. |
| Missing requirement and digest check | `provision::missing_requirement_reports_wl306_then_ensure_installs_a_verified_release` installs the newest compatible fixture and confirms the dependent set loads. `provision::digest_failure_leaves_no_installed_plugin` verifies refusal before extraction and publication. |
| UI fallback and version refusal | `service::unknown_ui_kinds_keep_namespace_bound_fallbacks_and_majors_are_checked` checks a known renderer, named opaque, body, and dock fallbacks, and both majors in the refusal. |
| Windows orphan prevention | `service::hard_killing_the_host_ends_its_service_process` kills the test's native host after the plugin answers. The plugin deliberately ignores EOF, and its own grandchild stays alive. The Python EOF test closes stdin while a handler is busy. |
| Version conflicts | `provision::load_refuses_a_mismatched_host_or_child_contract_and_names_both` and `provision::load_refuses_a_pairing_that_conflicts_with_another_loaded_set` check host, handshake, and loaded peer refusals. |

## Checks run

| Command | Result |
|---|---|
| `cargo test -p weave-provider --test service --test native` | 16 passed |
| `cargo test -p weave-provider --lib process::` | 13 passed |
| `cargo test -p weave-control --features plugins --test contracts --test control --test detached --test plugin_control --test provision` | 77 passed |
| `cargo test -p weave-contracts --test revisions --test sdk_headers` | 12 passed |
| `cargo test -p weave-plugin --test host` | 11 passed |
| `cargo test -p weave-lint --test cli` | 2 passed |
| `cargo test -p weave-host --features plugins --test bin` | 3 passed |
| `cargo test -p weave-node --test derive` | 8 passed |
| `cargo test -p weave-node --lib process::tests` | 1 passed |
| `C:/Users/Main/AppData/Local/Python/developenv/Scripts/python.exe -m unittest sdk.python.tests.test_weave_node_py.WorkerTest` | 7 passed with `PYTHONPATH` set to the repository root |
| `node --test sdk/ts/tests/worker.test.mjs` | 12 passed |
| `C:/Users/Main/AppData/Local/Python/developenv/Scripts/python.exe packaging/check-plugins.py` | Shipped empty catalog validated and printed a pairing table. Provisioning fixtures exercised the same catalog validator. |
| `cargo clippy -p weave-contracts -p weave-lint -p weave-plugin -p weave-provider -p weave-control -p weave-host -p weave-node --all-targets --features weave-host/plugins -- -D warnings` | Passed on Windows |
| `cargo clippy -p weave-provider --no-default-features --target x86_64-unknown-linux-gnu --lib -- -D warnings -A unused-variables` | Linux cross-check passed. This configuration has an existing unused `opts` in `conform.rs`; the unsuppressed cross-check reported it. |
| `cargo fmt --all -- --check` and `git diff --check` | Passed |

## Handoff

- The Windows hard-kill test ran locally. The same test now runs on Linux in Ubuntu CI and uses pidfds to observe direct-child exit and grandchild survival. The Linux test cross-compiled locally. Its runtime result is pending Ubuntu CI.
- The shipping catalog contains no real release pins by agreement. Released Craie and Silk archives and their installer bundles belong to the release milestones.
- M5 supplies namespace-bound UI declarations and fallback selection. M6 supplies the native renderers.
- The new detached and child-control exchanges use the service transport. The Rust SDK exposes detached jobs. Python and TypeScript service APIs cover RPC, child control, and events.

## Review follow-up

| Commit | Review change |
|---|---|
| `00722b8` | A failed relaunch rejects the queued compute with the set id and launch error while the supervisor keeps its restart backoff. The hard-kill fixture now runs on Windows and Linux. |
| `26c99a2` | Ensure can replace an unloaded dependency whose version falls outside the required range. It verifies the archive before moving the old install, preserves plugin data, and rolls back a failed publish. The loaded-set refusal names the installed version and required range and asks the caller to unload it. Bundled catalog validation requires HTTPS. Explicit fixture and development catalogs can still use local file URLs. |

| Command | Review result |
|---|---|
| `cargo test -p weave-provider --test service` | 10 passed on Windows, including the failed-relaunch regression and hard-kill test |
| `cargo test -p weave-control --features plugins --test provision` | 6 passed, including upgrade of an unloaded dependency and refusal while it is loaded |
| `cargo test -p weave-plugin --lib provision::tests` | 2 passed, covering catalog URL policy and restoration after a failed publish |
| `C:/Users/Main/AppData/Local/Python/developenv/Scripts/python.exe packaging/check-plugins.py` | Shipped catalog passed HTTPS-only validation |
| `cargo clippy -p weave-plugin -p weave-provider -p weave-control --all-targets --features weave-control/plugins -- -D warnings` | Passed on Windows |
| `cargo clippy -p weave-provider --no-default-features --target x86_64-unknown-linux-gnu --test service -- -D warnings -A unused-variables` | Linux integration test cross-check passed with the existing no-Wasm warning suppressed |
| `cargo fmt --all -- --check` and `git diff --check` | Passed |

The optional supervisor wake-up change remains open. Child frames still use
the existing receive interval.
