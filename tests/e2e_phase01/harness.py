# -*- coding: utf-8 -*-
"""Opaque-box E2E harness helpers for Weave Phases 0 & 1."""
from __future__ import annotations

import json
import os
import queue
import re
import shutil
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Dict, Iterable, List, Optional, Sequence, Tuple

ROOT = Path(__file__).resolve().parents[2]
RUST_ROOT = ROOT / "rust"
FIXTURES_DIR = Path(__file__).resolve().parent / "fixtures"
EXE = ".exe" if os.name == "nt" else ""


def cdylib_filename(crate_lib_name: str) -> str:
    if sys.platform == "win32":
        return f"{crate_lib_name}.dll"
    if sys.platform == "darwin":
        return f"lib{crate_lib_name}.dylib"
    return f"lib{crate_lib_name}.so"


def has_wasm32_wasip2() -> bool:
    """Return True iff rustc has the wasm32-wasip2 target sysroot installed."""
    rustc = shutil.which("rustc")
    if not rustc:
        return False
    proc = subprocess.run([rustc, "--print", "sysroot"], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=30)
    if proc.returncode != 0:
        return False
    sysroot = Path(proc.stdout.strip())
    return (sysroot / "lib" / "rustlib" / "wasm32-wasip2").is_dir()


def env_with_home(
    *,
    home: Optional[str] = None,
    userprofile: Optional[str] = None,
) -> Dict[str, str]:
    """Build an env dict overriding HOME/USERPROFILE while preserving rustup/cargo homes."""
    env = dict(os.environ)
    env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
    if home is None:
        env.pop("HOME", None)
    else:
        env["HOME"] = home
    if userprofile is None:
        env.pop("USERPROFILE", None)
    else:
        env["USERPROFILE"] = userprofile
    return env


_PY_VER_RE = re.compile(r"^python3\.\d+(\.exe)?$", re.IGNORECASE)
_CARGO_RESULT_RE = re.compile(
    r"test result:\s+\S+\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;"
)


def _is_python_launcher_dir(entry_path: Path) -> bool:
    for cand in ("python.exe", "python3.exe", "python", "python3"):
        if (entry_path / cand).is_file():
            return True
    try:
        sys_root = Path(os.environ.get("SystemRoot", r"C:\Windows")).resolve()
        is_sys_root = entry_path.resolve() == sys_root
    except OSError:
        is_sys_root = False
    try:
        for child in entry_path.iterdir():
            if not child.is_file():
                continue
            name_lower = child.name.lower()
            if _PY_VER_RE.match(name_lower):
                return True
            if not is_sys_root and name_lower in ("py.exe", "py"):
                return True
    except OSError:
        pass
    return False


def strip_python_from_path(env: Optional[Dict[str, str]] = None) -> Dict[str, str]:
    """Return an environment copy with Python removed from PATH and Python vars cleared."""
    base = dict(os.environ if env is None else env)
    for var in ("WEAVE_PYTHON", "PYTHONPATH", "PYTHONHOME", "VIRTUAL_ENV"):
        base.pop(var, None)
    path_keys = [k for k in list(base.keys()) if k.upper() == "PATH"]
    raw_parts = [base.pop(k) for k in path_keys if base.get(k)]
    raw_path = os.pathsep.join(raw_parts)
    kept: List[str] = []
    for entry in raw_path.split(os.pathsep):
        if not entry:
            continue
        if not _is_python_launcher_dir(Path(entry)):
            kept.append(entry)
    base["PATH"] = os.pathsep.join(kept)
    assert shutil.which("python", path=base["PATH"]) is None, "python still found on stripped PATH"
    assert shutil.which("python3", path=base["PATH"]) is None, "python3 still found on stripped PATH"
    return base


def run_cargo_test_checked(
    args: Sequence[str],
    *,
    min_passed: int = 1,
    env: Optional[Dict[str, str]] = None,
    cwd: Path = ROOT,
    timeout: int = 300,
    replace_env: bool = False,
) -> subprocess.CompletedProcess[str]:
    """Run `cargo test --offline ...` and assert >= min_passed tests ran and passed."""
    cmd = ["cargo", "test", "--offline", *args]
    if replace_env and env is not None:
        merged = {**env, "CARGO_NET_OFFLINE": "true"}
    else:
        merged = {**os.environ, "CARGO_NET_OFFLINE": "true", **(env or {})}
    proc = subprocess.run(
        cmd,
        capture_output=True,
        text=True, encoding="utf-8", errors="replace",
        cwd=str(cwd),
        env=merged,
        timeout=timeout,
    )
    assert proc.returncode == 0, (
        f"cargo test failed (exit {proc.returncode}): {' '.join(cmd)}\n"
        f"{proc.stdout}\n{proc.stderr}"
    )
    matches = _CARGO_RESULT_RE.findall(proc.stdout)
    assert matches, (
        f"cargo test emitted no 'test result:' summary for {' '.join(cmd)}:\n"
        f"{proc.stdout}\n{proc.stderr}"
    )
    total_passed = sum(int(p) for p, _ in matches)
    total_failed = sum(int(f) for _, f in matches)
    assert total_failed == 0, f"cargo test reported {total_failed} failures:\n{proc.stdout}"
    assert total_passed >= min_passed, (
        f"cargo test ran only {total_passed} passed tests (expected >= {min_passed}) "
        f"for {' '.join(cmd)}:\n{proc.stdout}"
    )
    return proc


def locate_rust_tool(
    bin_name: str,
    target_dir: Path,
    *,
    package: Optional[str] = None,
    features: Sequence[str] = (),
) -> Path:
    """Locate or build a Rust CLI binary from the workspace using --offline."""
    filename = f"{bin_name}{EXE}"
    env_dir = os.environ.get("WEAVE_RUST_TOOLS")
    effective_target = (
        target_dir / f"feat_{'_'.join(sorted(features))}" if features else target_dir
    )
    candidates: List[Path] = []
    if env_dir:
        candidates.append(Path(env_dir) / filename)
    candidates.append(effective_target / "debug" / filename)
    for cand in candidates:
        if cand.is_file():
            return cand

    pkg = package or bin_name
    cargo = shutil.which("cargo")
    assert cargo is not None, f"cargo not found on PATH while building {pkg}"
    cmd = [
        cargo,
        "build",
        "--offline",
        "--manifest-path",
        str(RUST_ROOT / "Cargo.toml"),
        "-p",
        pkg,
        "--bin",
        bin_name,
    ]
    if features:
        cmd.extend(["--features", ",".join(features)])
    env = {
        **os.environ,
        "CARGO_TARGET_DIR": str(effective_target),
        "CARGO_NET_OFFLINE": "true",
    }
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600, env=env)
    assert proc.returncode == 0, (
        f"Failed to build {bin_name} (package={pkg}, features={features}):\n"
        f"{proc.stderr[-3000:]}"
    )
    built = effective_target / "debug" / filename
    assert built.is_file(), f"Expected built binary at {built}"
    return built


def stage_crate_copy(src_dir: Path, dest_dir: Path) -> Path:
    """Copy a standalone fixture crate into dest_dir and ensure Cargo.lock exists."""
    if dest_dir.exists():
        shutil.rmtree(dest_dir)
    shutil.copytree(
        src_dir,
        dest_dir,
        ignore=shutil.ignore_patterns("target", "Cargo.lock"),
    )
    lock_src = RUST_ROOT / "Cargo.lock"
    if lock_src.is_file() and not (dest_dir / "Cargo.lock").is_file():
        shutil.copy2(lock_src, dest_dir / "Cargo.lock")
    # Rewrite relative path dependencies to absolute paths so staged copies resolve rust/.
    cargo_toml = dest_dir / "Cargo.toml"
    text = cargo_toml.read_text(encoding="utf-8")
    rust_posix = RUST_ROOT.as_posix()
    text = text.replace("../../../../rust/", f"{rust_posix}/")
    cargo_toml.write_text(text, encoding="utf-8")
    return dest_dir


def build_plugin_crate(
    crate_dir: Path,
    target_dir: Path,
    *,
    work_dir: Optional[Path] = None,
    features: Sequence[str] = (),
    bin_name: Optional[str] = None,
    lib: bool = False,
    target: Optional[str] = None,
    release: bool = False,
) -> subprocess.CompletedProcess[str]:
    """Build a standalone plugin crate offline into target_dir (never inside fixtures/)."""
    cargo = shutil.which("cargo")
    assert cargo is not None, "cargo not found on PATH"
    staged = stage_crate_copy(crate_dir, work_dir) if work_dir is not None else crate_dir
    if work_dir is None:
        lock_src = RUST_ROOT / "Cargo.lock"
        if lock_src.is_file() and not (staged / "Cargo.lock").is_file():
            shutil.copy2(lock_src, staged / "Cargo.lock")

    cmd = [cargo, "build", "--offline", "--manifest-path", str(staged / "Cargo.toml")]
    if lib:
        cmd.append("--lib")
    if bin_name:
        cmd.extend(["--bin", bin_name])
    if features:
        cmd.extend(["--features", ",".join(features)])
    if target:
        cmd.extend(["--target", target])
    if release:
        cmd.append("--release")
    env = {**os.environ, "CARGO_TARGET_DIR": str(target_dir), "CARGO_NET_OFFLINE": "true"}
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600, env=env)


def build_provider_probe(target_dir: Path, work_dir: Path) -> Path:
    """Build the e2e-provider-probe binary offline into target_dir (never inside fixtures/)."""
    res = build_plugin_crate(
        FIXTURES_DIR / "provider_probe",
        target_dir,
        work_dir=work_dir,
        bin_name="e2e-provider-probe",
    )
    assert res.returncode == 0, f"provider_probe build failed:\n{res.stdout}\n{res.stderr}"
    exe = target_dir / "debug" / f"e2e-provider-probe{EXE}"
    assert exe.is_file(), f"Missing provider_probe binary at {exe}"
    return exe


def write_plugin_manifest(
    set_dir: Path,
    plugin_id: str,
    *,
    publisher: Optional[str] = "e2e",
    format_ver: str = "weave-plugin 1.1",
    weave_range: str = ">=0.1, <0.2",
    capabilities: Optional[Dict[str, Any]] = None,
    components: Optional[List[Dict[str, Any]]] = None,
    artefact: Optional[Path] = None,
    provider: str = "native",
    contract: str = "weave-node 1.1",
    nodes: Sequence[str] = (),
) -> Path:
    """Write a compliant weave-plugin.toml and optionally copy an artefact into bin/."""
    set_dir.mkdir(parents=True, exist_ok=True)
    if artefact is not None:
        bin_dir = set_dir / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        dest = bin_dir / artefact.name
        if artefact.resolve() != dest.resolve():
            shutil.copy2(artefact, dest)

    lines: List[str] = []
    if format_ver:
        lines.append(f'format = "{format_ver}"')
        lines.append("")
    lines.append("[plugin]")
    if publisher:
        lines.append(f'publisher = "{publisher}"')
    lines.extend([
        f'id = "{plugin_id}"',
        'version = "0.1.0"',
        f'weave = "{weave_range}"',
        "",
    ])

    if capabilities:
        lines.append("[capabilities]")
        for k, v in capabilities.items():
            lines.append(f"{k} = {json.dumps(v)}")
        lines.append("")

    comps = components
    if comps is None:
        rel_path = f"bin/{artefact.name}" if artefact is not None else None
        comp: Dict[str, Any] = {
            "id": f"{plugin_id}.kernels",
            "provider": provider,
            "contract": contract,
            "nodes": list(nodes),
        }
        if rel_path is not None:
            comp["path"] = rel_path
        comps = [comp]

    for comp in comps:
        lines.append("[[component]]")
        for k, v in comp.items():
            lines.append(f"{k} = {json.dumps(v)}")
        lines.append("")

    manifest_path = set_dir / "weave-plugin.toml"
    manifest_path.write_text("\n".join(lines), encoding="utf-8")
    return manifest_path


def find_plugin_kind(client: "ControlRpcClient", kind_suffix: str) -> str:
    """Return the short registered kind name matching kind_suffix from plugins.list."""
    listed = client.call("plugins.list")
    for s in listed.get("sets", []):
        for k in s.get("kinds", []):
            short = str(k).split(":")[-1]
            if short == kind_suffix or str(k) == kind_suffix:
                return short
    raise AssertionError(f"Plugin kind {kind_suffix!r} not found in plugins.list: {listed}")


class RpcError(RuntimeError):
    """JSON-RPC 2.0 error raised by ControlRpcClient."""

    def __init__(self, code: int, message: str, data: Any = None) -> None:
        super().__init__(f"RPC error {code}: {message}")
        self.code = code
        self.message = message
        self.data = data


class ControlRpcClient:
    """Opaque-box stdio newline-delimited JSON-RPC 2.0 client for weave-control."""

    def __init__(
        self,
        exe: Path,
        args: Sequence[str] = (),
        *,
        env: Optional[Dict[str, str]] = None,
        cwd: Path = ROOT,
        drafts: bool = False,
    ) -> None:
        self.exe = exe
        self.args = list(args)
        merged_env = dict(env or {})
        if drafts:
            merged_env["WEAVE_CONTRACT_DRAFTS"] = "1"
        self.env = merged_env or None
        self.cwd = cwd
        self._proc: Optional[subprocess.Popen[str]] = None
        self._next_id = 1
        self._responses: "queue.Queue[Optional[Dict[str, Any]]]" = queue.Queue()
        self.events: List[Tuple[float, Dict[str, Any]]] = []
        self._reader: Optional[threading.Thread] = None

    def __enter__(self) -> "ControlRpcClient":
        merged_env = {**os.environ, **(self.env or {})}
        self._proc = subprocess.Popen(
            [str(self.exe), *self.args],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True, encoding="utf-8", errors="replace",
            bufsize=1,
            cwd=str(self.cwd),
            env=merged_env,
        )
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self._proc is not None:
            try:
                if self._proc.stdin:
                    self._proc.stdin.close()
            except OSError:
                pass
            try:
                self._proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self._proc.kill()
                self._proc.wait(timeout=5)

    def _read_loop(self) -> None:
        assert self._proc is not None and self._proc.stdout is not None
        for line in self._proc.stdout:
            line = line.strip()
            if not line:
                continue
            msg = json.loads(line)
            if "id" not in msg and msg.get("method") == "weave.events":
                self.events.append((time.monotonic(), msg.get("params") or {}))
            else:
                self._responses.put(msg)
        self._responses.put(None)

    def call(self, method: str, timeout: float = 15.0, **params: Any) -> Any:
        assert self._proc is not None and self._proc.stdin is not None
        req_id = self._next_id
        self._next_id += 1
        payload = {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}
        self._proc.stdin.write(json.dumps(payload) + "\n")
        self._proc.stdin.flush()
        deadline = time.monotonic() + timeout
        while True:
            rem = deadline - time.monotonic()
            if rem <= 0:
                stderr = self._proc.stderr.read() if self._proc.stderr else ""
                raise TimeoutError(f"Timed out waiting for {method}: stderr={stderr[-1000:]}")
            msg = self._responses.get(timeout=rem)
            if msg is None:
                stderr = self._proc.stderr.read() if self._proc.stderr else ""
                raise RuntimeError(f"weave-control exited before replying to {method}: {stderr}")
            if msg.get("id") != req_id:
                continue
            if "error" in msg and msg["error"] is not None:
                err = msg["error"]
                raise RpcError(err["code"], err["message"], err.get("data"))
            return msg.get("result")

    def subscribe(self, since: int = 0) -> Dict[str, Any]:
        return self.call("events.subscribe", since=since)

    def poll_events_until(
        self,
        predicate: Any,
        *,
        timeout: float = 10.0,
        interval_s: float = 0.025,
        poll_method: str = "graph.start",
    ) -> List[Tuple[float, Dict[str, Any]]]:
        """Poll the server via poll_method (default graph.start) until predicate(events) is True."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if predicate(self.events):
                return list(self.events)
            # Step Flight / flush server notifications.
            self.call(poll_method)
            time.sleep(interval_s)
        return list(self.events)


class WorkerWireClient:
    """Opaque-box binary-framed client speaking weave-node process.md protocol."""

    def __init__(
        self,
        cmd: Sequence[str],
        *,
        env: Optional[Dict[str, str]] = None,
        cwd: Path = ROOT,
    ) -> None:
        self.cmd = list(cmd)
        self.env = env
        self.cwd = cwd
        self._proc: Optional[subprocess.Popen[bytes]] = None

    def __enter__(self) -> "WorkerWireClient":
        merged_env = {**os.environ, **(self.env or {})}
        self._proc = subprocess.Popen(
            self.cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=str(self.cwd),
            env=merged_env,
        )
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self._proc is not None:
            try:
                self.send({"op": "bye"})
            except Exception:  # noqa: BLE001
                pass
            try:
                if self._proc.stdin:
                    self._proc.stdin.close()
            except OSError:
                pass
            try:
                self._proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self._proc.kill()
                self._proc.wait(timeout=5)

    def send(self, header: Dict[str, Any], payload: bytes = b"") -> None:
        assert self._proc is not None and self._proc.stdin is not None
        hb = json.dumps(header).encode("utf-8")
        frame = struct.pack("<I", len(hb)) + hb + struct.pack("<Q", len(payload)) + payload
        self._proc.stdin.write(frame)
        self._proc.stdin.flush()

    def recv(self) -> Optional[Tuple[Dict[str, Any], bytes]]:
        assert self._proc is not None and self._proc.stdout is not None
        raw_hlen = self._proc.stdout.read(4)
        if not raw_hlen:
            return None
        if len(raw_hlen) < 4:
            raise EOFError("Truncated frame header length")
        (hlen,) = struct.unpack("<I", raw_hlen)
        header = json.loads(self._proc.stdout.read(hlen).decode("utf-8"))
        raw_plen = self._proc.stdout.read(8)
        if len(raw_plen) < 8:
            raise EOFError("Truncated frame payload length")
        (plen,) = struct.unpack("<Q", raw_plen)
        payload = self._proc.stdout.read(plen) if plen else b""
        return header, payload

    def drain_until(self, terminal_ops: Iterable[str]) -> List[Tuple[Dict[str, Any], bytes]]:
        ops = set(terminal_ops)
        frames: List[Tuple[Dict[str, Any], bytes]] = []
        while True:
            frame = self.recv()
            if frame is None:
                break
            frames.append(frame)
            if frame[0].get("op") in ops:
                break
        return frames
