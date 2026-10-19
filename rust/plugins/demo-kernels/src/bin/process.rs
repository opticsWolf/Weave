//! demo-kernels as a child process (`--features process`).
fn main() {
    weave_node::process::serve(&demo_kernels::WEAVE_NODES);
}
