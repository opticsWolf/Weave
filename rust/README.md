# Weave engine core (Rust)

First draft of the Weave dataflow engine in Rust. Design, parity results, benchmarks and next steps are in [`docs/RUST_CORE_DRAFT.md`](../docs/RUST_CORE_DRAFT.md).

- **`crates/weave-core`** — the engine: graph, dirty propagation, lazy pull, states, caches, parallel scheduling, native kernels, the `weave-headless-1.0` file format. No Python, no GUI.
- **`crates/weave-py`** — pyo3 bindings, built with maturin into the Python module `weave_rs`.

```bash
cargo test --workspace --release
cargo run --release --bin weave-run -- graph.json [--parallel] [--threads N]

cd crates/weave-py && maturin build --release
pip install ../../target/wheels/weave_rs-*.whl
```

From Weave, `weave.engine.rust_backend.RustGraph` hosts declarative nodes on this engine.
