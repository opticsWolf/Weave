# table-compare

Standalone tool that compares Weave's table operations (`group_by`, `join_tables`,
`filter_mask`, and sorting via `Column::cmp_rows`) against Polars on random tables
and measures how Polars treats `NaN` and `-0.0`.

This crate is excluded from the main Weave workspace so Polars never enters the
app, CI, or `cargo deny`.

## Run

```powershell
$env:CARGO_BUILD_JOBS='4'
cargo run --manifest-path tools/table-compare/Cargo.toml --release
```

Pass `--trials N` (default `50`) and `--seed S` (default `20261229`) to change
the random run.
