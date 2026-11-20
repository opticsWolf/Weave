"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

RUST_APP_PLAN M2's *done when*, checked end to end:

    python rust/apps/weave-gpui/tools/smoke_bundled.py [--keep] [--work DIR]

1. Lays out an app folder by hand, as M8's installer will: a built
   ``weave-gpui.exe`` (``--features plugins``), ``runtime/python`` (a copy
   of the standalone CPython this interpreter was made from, without its
   third-party packages) and ``runtime/site-packages`` (Weave's own
   package, without its plugins).
2. Writes a plugin set of ``@node`` Python nodes, and authors a session of
   native and Python nodes in two parallel chains through the
   ``weave-control`` binary (``--features plugins``).
3. Runs ``weave-gpui.exe --evaluate`` on it with no Python anywhere it
   could find one: no ``PATH`` entry holding a Python, no ``WEAVE_PYTHON``,
   ``PYTHONPATH`` or ``PYTHONHOME``. It must say it chose the bundled
   runtime, and every node must compute.
4. Round-trips the result through the Qt app (``python -m weave.control
   serve --canvas``, this interpreter with PySide6), and through
   ``weave-gpui.exe`` again, and checks the nodes, their values and the
   wires came back unchanged.

Run it from the repository root after building both binaries:

    cargo build --features plugins                      (rust/apps/weave-gpui)
    cargo build -p weave-control --features plugins     (rust)

Exits 0 when every step passed.
"""
import argparse
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
EXE = ".exe" if os.name == "nt" else ""
GPUI = ROOT / "rust" / "apps" / "weave-gpui" / "target" / "debug" / f"weave-gpui{EXE}"
CONTROL = ROOT / "rust" / "target" / "debug" / f"weave-control{EXE}"

NODES = '''"""Smoke-test nodes: plain @node functions, run in workers."""
import os
from weave.sdk import node, Float


@node(outputs={"y": "float"}, category="Smoke", description="x times k")
def SmokeGain(x: float, k: float = Float("k", "Factor", default=2.0)) -> float:
    return (x or 0.0) * k


@node(outputs={"pid": "int"}, category="Smoke", description="the process it runs in")
def SmokePid() -> int:
    return os.getpid()
'''

MANIFEST = """[plugin]
id = "smoke"
version = "0.1.0"
weave = ">=0.1, <0.2"

[[component]]
id = "smoke.nodes"
provider = "python"
module = "smoke_nodes"
contract = "weave-node 1.0"
nodes = ["SmokeGain", "SmokePid"]
"""


def step(text):
    print(f"\n== {text}", flush=True)


def fail(text):
    print(f"FAILED: {text}", flush=True)
    sys.exit(1)


class Rpc:
    """weave-control JSON-RPC over a line stream (a pipe or a socket)."""

    def __init__(self, reader, writer):
        self.reader, self.writer, self.next_id = reader, writer, 0

    def call(self, method, **params):
        self.next_id += 1
        line = json.dumps({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})
        self.writer.write(line + "\n")
        self.writer.flush()
        while True:
            reply = self.reader.readline()
            if not reply:
                fail(f"{method}: the server went away")
            msg = json.loads(reply)
            if msg.get("id") != self.next_id:
                continue  # an event note
            if "error" in msg:
                fail(f"{method}: {msg['error']}")
            return msg["result"]


def lay_out_app(work):
    """The app folder: the executable and a runtime of its own."""
    app = work / "app"
    app.mkdir()
    shutil.copy2(GPUI, app / GPUI.name)
    base = Path(sys.base_prefix)
    skip_site = base / "Lib" / "site-packages"

    def ignore(folder, names):
        if Path(folder) == skip_site:
            return names  # the standard library only
        return [n for n in names if n == "__pycache__"]

    shutil.copytree(base, app / "runtime" / "python", ignore=ignore)
    site = app / "runtime" / "site-packages"
    shutil.copytree(
        ROOT / "weave",
        site / "weave",
        ignore=shutil.ignore_patterns("__pycache__", "plugins", ".claude", "tests"),
    )
    return app


def write_plugins(work):
    root = work / "plugins"
    pkg = root / "smoke" / "smoke_nodes"
    pkg.mkdir(parents=True)
    (pkg / "__init__.py").write_text("")
    (pkg / "nodes.py").write_text(NODES, encoding="utf-8")
    (root / "smoke" / "weave-plugin.toml").write_text(MANIFEST)
    return root


def author_session(work, plugins):
    """Two chains, evaluated in parallel: constant -> SmokeGain -> native
    arithmetic, twice; and SmokePid. Authored with the dev interpreter."""
    env = dict(os.environ, WEAVE_CONTRACT_DRAFTS="1", WEAVE_PYTHON=sys.executable)
    proc = subprocess.Popen(
        [str(CONTROL), "--plugins", str(plugins), "--grant-new"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env,
    )
    rpc = Rpc(proc.stdout, proc.stdin)
    rpc.call("weave.handshake", revision="1.1-draft")
    loaded = rpc.call("plugins.load")
    if loaded["loaded"] != ["local/smoke"]:
        fail(f"the smoke set did not load: {loaded}")

    def add(kind, pos, **params):
        return rpc.call("node.add", kind=kind, pos=pos, params=params)["uid"]

    for row, (value, k) in enumerate([(2.0, 3.0), (5.0, 4.0)]):
        y = 40.0 + 220.0 * row
        c = add("weave.core.constant", [40.0, y], value=value)
        g = add("SmokeGain", [300.0, y], k=k)
        a = add("weave.math.arithmetic", [560.0, y], B=10.0)
        rpc.call("wire.connect", src=c, output="out", dst=g, input="x", check_types=False)
        rpc.call("wire.connect", src=g, output="y", dst=a, input="A", check_types=False)
    add("SmokePid", [40.0, 480.0])
    text = rpc.call("session.save")["text"]
    proc.stdin.close()
    proc.wait(timeout=30)
    path = work / "session.json"
    path.write_text(text, encoding="utf-8")
    return path


def no_python_env():
    """The environment with nothing that leads to a Python."""
    env = {k: v for k, v in os.environ.items() if k.upper() not in
           ("WEAVE_PYTHON", "PYTHONPATH", "PYTHONHOME", "VIRTUAL_ENV", "CONDA_PREFIX")}
    keep = []
    for entry in env.get("PATH", "").split(os.pathsep):
        if not entry:
            continue
        p = Path(entry)
        if any((p / name).exists() for name in (f"python{EXE}", f"python3{EXE}", f"py{EXE}")):
            continue
        if "python" in entry.lower() or "windowsapps" in entry.lower():
            continue  # the Store's python stub too
        keep.append(entry)
    env["PATH"] = os.pathsep.join(keep)
    return env


def evaluate(app, plugins, session, out):
    cmd = [str(app / GPUI.name), "--plugins", str(plugins), "--grant-new", "--session", str(session),
           "--evaluate", str(out)]
    r = subprocess.run(cmd, capture_output=True, text=True, env=no_python_env(), timeout=300)
    print(r.stderr.strip())
    print(r.stdout.strip())
    if not re.search(r"Python workers run .*\(bundled\)", r.stderr):
        fail("the app did not choose its bundled runtime")
    if r.returncode != 0:
        fail(f"weave-gpui --evaluate exited {r.returncode}")
    report, values = (json.loads(line) for line in r.stdout.strip().splitlines()[-2:])
    if report["errors"] or report["dirty"]:
        fail(f"not every node computed: {report}")
    # constant -> SmokeGain -> + 10: 2 * 3 + 10 and 5 * 4 + 10.
    kinds = {n["id"]: n["class"] for n in json.loads(Path(out).read_text(encoding="utf-8"))["nodes"]}
    sums = sorted(v.get("result") for uid, v in values.items() if kinds.get(uid) == "PythonArithmeticNode")
    if sums != [16.0, 30.0]:
        fail(f"the chains computed {sums}, not [16.0, 30.0]")
    pids = [v.get("pid") for uid, v in values.items() if kinds.get(uid) == "SmokePid"]
    if len(pids) != 1 or not isinstance(pids[0], int):
        fail(f"SmokePid computed {pids}")
    print(f"computed {sums}; Python nodes ran in process {pids[0]}")
    return out


def qt_round_trip(work, plugins, src):
    """Open *src* on the Qt canvas host, and save it again from there."""
    env = dict(os.environ, QT_QPA_PLATFORM="offscreen", WEAVE_PYTHON=sys.executable)
    cmd = [sys.executable, "-m", "weave.control", "serve", "--canvas", "--bundled", "--drafts", "--tcp", "127.0.0.1:0",
           "--plugins", str(plugins), "--grant-new", "--session", str(src)]
    proc = subprocess.Popen(cmd, cwd=str(ROOT), stderr=subprocess.PIPE, text=True, env=env)
    addr = None
    seen = []
    for line in proc.stderr:
        seen.append(line.rstrip())
        m = re.search(r"listening on (\S+):(\d+)", line)
        if m:
            addr = (m.group(1), int(m.group(2)))
            break
    if addr is None:
        proc.kill()
        fail("the Qt canvas host did not start:\n" + "\n".join(seen[-30:]))
    # Keep reading its standard error, or a full pipe stops it.
    import threading
    threading.Thread(target=lambda: [None for _ in proc.stderr], daemon=True).start()
    try:
        with socket.create_connection(addr, timeout=120) as sock:
            f = sock.makefile("rw", encoding="utf-8", newline="\n")
            rpc = Rpc(f, f)
            rpc.call("weave.handshake")
            text = rpc.call("session.save")["text"]
    finally:
        proc.kill()
        proc.wait(timeout=30)
    path = work / "qt.json"
    path.write_text(text, encoding="utf-8")
    return path


def graph_of(path):
    """What must survive a round trip: each node's class, title, place
    and values, and the wires."""
    doc = json.loads(Path(path).read_text(encoding="utf-8"))
    nodes, wires = {}, set()
    for n in doc.get("nodes", []):
        body = n.get("document") or n
        uid = n.get("id") or body.get("uid")
        pos = (body.get("meta") or {}).get("pos")
        nodes[uid] = (n.get("class") or body.get("class"), body.get("title"), json.dumps(pos),
                      json.dumps(body.get("params") or {}, sort_keys=True))
    for w in doc.get("connections", []):
        wires.add((w["source_node_id"], w["source_port_name"], w["target_node_id"], w["target_port_name"]))
    return nodes, wires


def same(a, b, what):
    ga, gb = graph_of(a), graph_of(b)
    if ga != gb:
        print(f"-- {a.name}: {ga}\n-- {b.name}: {gb}")
        fail(f"{what} changed the graph")
    print(f"{what}: {len(ga[0])} nodes and {len(ga[1])} wires unchanged")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[1])
    ap.add_argument("--work", type=Path, help="lay out here (default: a new temporary folder)")
    ap.add_argument("--keep", action="store_true", help="keep the work folder")
    args = ap.parse_args()
    for exe in (GPUI, CONTROL):
        if not exe.is_file():
            fail(f"build it first: {exe}")
    work = args.work or Path(tempfile.mkdtemp(prefix="weave-smoke-"))
    work.mkdir(parents=True, exist_ok=True)
    print(f"work folder: {work}")
    try:
        step("lay out the app with a runtime of its own")
        app = lay_out_app(work)
        plugins = write_plugins(work)
        step("author a session of native and Python nodes")
        session = author_session(work, plugins)
        step("evaluate it in weave-gpui with no system Python")
        first = evaluate(app, plugins, session, work / "evaluated.json")
        same(session, first, "evaluating and saving in weave-gpui")
        step("round-trip it through the Qt app")
        qt = qt_round_trip(work, plugins, first)
        same(first, qt, "the Qt app")
        step("and back into weave-gpui")
        again = evaluate(app, plugins, qt, work / "again.json")
        same(qt, again, "weave-gpui again")
        print("\nPASSED")
    finally:
        if not args.keep and not args.work:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
