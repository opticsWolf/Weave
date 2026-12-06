#!/usr/bin/env bash
# Stage Weave's single-folder Linux/macOS bundle from a built `rust/target`.
#
# The bundle is what the installers wrap and what a user can run in place:
#
#   <bundle>/
#     weave                     compiled from `weave-gpui` (--features silk,plugins-wasm)
#     weave-dev                 compiled from `weave-dev`
#     sidecars/
#       sidecars.json           copied from packaging/sidecars.json when present
#       silk-onnx-serve         only when --onnx-serve is given
#     LICENSES/                 copied from the repo's LICENSES/
#     LICENSE                   AGPL-3.0-only
#     README.txt                quickstart + sidecar install
#
# Zero Python is bundled: nothing here copies an interpreter, libpython or a `.py`
# file, and the script fails if one appears in the output (M8). `uv` fetches an
# isolated worker environment only if a user installs a legacy `.py` plugin.
#
# Usage:
#   packaging/stage.sh [--version V] [--target-dir DIR] [--out-dir DIR]
#                      [--onnx-serve PATH] [--smoke-test] [--tarball] [--force]
set -euo pipefail

version="0.0.0-dev"
target_dir="rust/target/release"
out_dir=""
onnx_serve=""
smoke_test=0
tarball=0
force=0

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "${script_dir}/.." && pwd)"

usage() {
    cat <<'EOF'
usage: packaging/stage.sh [options]

  --version V        version stamped into README.txt and the archive name
  --target-dir DIR   directory holding the built binaries (rust/target/release)
  --out-dir DIR      bundle directory to create (dist/weave-<target>)
  --onnx-serve PATH  built silk-onnx-serve (or the folder holding it)
  --smoke-test       run `weave-dev --help` and `weave --help` with no Python on PATH
  --tarball          also write the portable .tar.gz beside the bundle
  --force            replace an existing --out-dir
EOF
}

die() {
    printf 'stage.sh: %s\n' "$*" >&2
    exit 1
}

step() {
    printf '\n==> %s\n' "$*"
}

while [ $# -gt 0 ]; do
    case "$1" in
        --version)     version="${2:?--version needs a value}"; shift 2 ;;
        --target-dir)  target_dir="${2:?--target-dir needs a value}"; shift 2 ;;
        --out-dir)     out_dir="${2:?--out-dir needs a value}"; shift 2 ;;
        --onnx-serve)  onnx_serve="${2:?--onnx-serve needs a value}"; shift 2 ;;
        --smoke-test)  smoke_test=1; shift ;;
        --tarball)     tarball=1; shift ;;
        --force)       force=1; shift ;;
        -h|--help)     usage; exit 0 ;;
        *)             die "unknown argument: $1 (try --help)" ;;
    esac
done

# ---------------------------------------------------------------- platform ----
case "$(uname -s)" in
    Linux)  target="linux-x86_64" ;;
    Darwin)
        case "$(uname -m)" in
            arm64|aarch64) target="macos-aarch64" ;;
            x86_64)        target="macos-x86_64" ;;
            *)             die "unsupported Darwin machine: $(uname -m)" ;;
        esac
        ;;
    *) die "unsupported platform: $(uname -s) (use packaging/stage.ps1 on Windows)" ;;
esac

[ -n "${out_dir}" ] || out_dir="dist/weave-${target}"

resolve() {
    case "$1" in
        /*) printf '%s' "$1" ;;
        *)  printf '%s/%s' "${repo_root}" "$1" ;;
    esac
}

target_dir="$(resolve "${target_dir}")"
out_dir="$(resolve "${out_dir}")"

# ---------------------------------------------------------------- validation --
step "staging Weave ${version} for ${target}"

weave_source="${target_dir}/weave-gpui"
dev_source="${target_dir}/weave-dev"

[ -f "${weave_source}" ] || die "missing ${weave_source}. Build first: cargo build --release -p weave-gpui --features silk,plugins-wasm -p weave-dev"
[ -f "${dev_source}" ]   || die "missing ${dev_source}. Build first: cargo build --release -p weave-gpui --features silk,plugins-wasm -p weave-dev"

license_file="${repo_root}/LICENSE"
licenses_dir="${repo_root}/LICENSES"
[ -f "${license_file}" ]   || die "missing ${license_file}"
[ -d "${licenses_dir}" ]   || die "missing ${licenses_dir}"

onnx_source=""
if [ -n "${onnx_serve}" ]; then
    onnx_source="$(resolve "${onnx_serve}")"
    if [ -d "${onnx_source}" ]; then
        onnx_source="${onnx_source}/silk-onnx-serve"
    fi
    [ -f "${onnx_source}" ] || die "--onnx-serve was given but ${onnx_serve} does not hold silk-onnx-serve"
fi

if [ -e "${out_dir}" ]; then
    [ "${force}" -eq 1 ] || die "${out_dir} already exists; pass --force to replace it"
    rm -rf -- "${out_dir}"
fi

# ------------------------------------------------------------------- staging --
mkdir -p -- "${out_dir}"
sidecars_dir="${out_dir}/sidecars"

step "weave <- ${weave_source}"
install -m 0755 -- "${weave_source}" "${out_dir}/weave"

step "weave-dev <- ${dev_source}"
install -m 0755 -- "${dev_source}" "${out_dir}/weave-dev"

# The sidecar folder exists whether or not it holds anything: Silk discovers
# sidecars in a `sidecars/` folder beside the executable, and the installer's
# opt-in download writes here.
mkdir -p -- "${sidecars_dir}"

if [ -f "${script_dir}/sidecars.json" ]; then
    step "sidecars/sidecars.json <- packaging/sidecars.json"
    install -m 0644 -- "${script_dir}/sidecars.json" "${sidecars_dir}/sidecars.json"
else
    printf '    (no packaging/sidecars.json; skipping the pinned sidecar manifest)\n'
fi

if [ -n "${onnx_source}" ]; then
    step "sidecars/silk-onnx-serve <- ${onnx_source}"
    install -m 0755 -- "${onnx_source}" "${sidecars_dir}/silk-onnx-serve"
fi

step "LICENSE, LICENSES/"
install -m 0644 -- "${license_file}" "${out_dir}/LICENSE"
mkdir -p -- "${out_dir}/LICENSES"
for file in "${licenses_dir}"/*; do
    [ -e "${file}" ] || continue
    install -m 0644 -- "${file}" "${out_dir}/LICENSES/$(basename -- "${file}")"
done

cat > "${out_dir}/README.txt" <<EOF
Weave ${version} (${target})

No Python is bundled, and none is needed. The window and the CLI are native
Rust binaries that evaluate graphs in process; uv fetches an isolated worker
environment only if you install a legacy .py plugin of your own.

  weave            the Weave window (open a .weave file, or run it bare)
  weave-dev        the node developer CLI: scaffold, build, check, compile

Sidecars (optional; they never load inside weave):

  ./weave-dev sidecar install all --dir sidecars

downloads the pinned llama-server (GGUF), silk-onnx-serve (ONNX, PDF) and okf
release builds for this platform and verifies their SHA-256 checksums. See
sidecars/sidecars.json for the exact pins. silk-onnx-serve ships in this folder
when the release was built with it.

Licence: AGPL-3.0-only. See LICENSE and LICENSES/.
EOF
chmod 0644 -- "${out_dir}/README.txt"

# --------------------------------------------------------------- zero python --
# M8's invariant, checked rather than promised: no interpreter, no extension
# module, no site-packages tree.
step "checking for bundled Python"
python_files="$(find "${out_dir}" -type f \( \
    -name '*.py' -o -name '*.pyc' -o -name '*.pyd' -o -name '*.pyo' -o \
    -name 'python*' -o -name 'libpython*' -o -name 'libpython*.so*' -o -name 'libpython*.dylib' \
    \) -print)"
if [ -n "${python_files}" ]; then
    printf 'the bundle must not contain Python, but it holds:\n%s\n' "${python_files}" >&2
    exit 1
fi
printf '    zero Python files\n'

# ---------------------------------------------------------------- smoke test --
if [ "${smoke_test}" -eq 1 ]; then
    step "smoke test with Python removed from PATH"

    # Every PATH entry whose name mentions Python goes, and so does any that
    # actually holds an interpreter: uv and pip shims live in folders whose name
    # says nothing (`.local/bin`, `~/.venv/bin`). The smoke test cannot borrow an
    # interpreter the bundle does not ship, whether by name or by contents.
    scrubbed=""
    IFS=':' read -r -a entries <<< "${PATH}"
    for entry in "${entries[@]}"; do
        [ -n "${entry}" ] || continue
        case "${entry}" in
            *[Pp][Yy][Tt][Hh][Oo][Nn]*) continue ;;
        esac
        if [ -e "${entry}/python" ] || [ -e "${entry}/python3" ] || [ -e "${entry}/python.exe" ]; then
            continue
        fi
        scrubbed="${scrubbed:+${scrubbed}:}${entry}"
    done

    if PATH="${scrubbed}" command -v python3 >/dev/null 2>&1; then
        die "python3 is still reachable with a scrubbed PATH; the smoke test would prove nothing"
    fi

    dev_output="$(PATH="${scrubbed}" "${out_dir}/weave-dev" --help)"
    [ -n "${dev_output}" ] || die "weave-dev --help printed nothing"
    weave_output="$(PATH="${scrubbed}" "${out_dir}/weave" --help)"
    [ -n "${weave_output}" ] || die "weave --help printed nothing"
    printf '    weave-dev --help and weave --help both ran with no Python on PATH\n'
fi

# ------------------------------------------------------------------- archive --
archive=""
if [ "${tarball}" -eq 1 ]; then
    parent="$(dirname -- "${out_dir}")"
    archive="${parent}/weave-${version}-${target}.tar.gz"
    step "tarball ${archive}"
    rm -f -- "${archive}"
    tar -czf "${archive}" -C "${parent}" "$(basename -- "${out_dir}")"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "${archive}" | awk '{print "    SHA256 " $1}'
    else
        shasum -a 256 "${archive}" | awk '{print "    SHA256 " $1}'
    fi
fi

# --------------------------------------------------------------------- report --
count="$(find "${out_dir}" -type f | wc -l | tr -d ' ')"
size="$(du -sh "${out_dir}" | cut -f1)"

printf '\nstaged %s (%s) in %s\n' "${version}" "${target}" "${out_dir}"
printf '  files:  %s\n' "${count}"
printf '  size:   %s\n' "${size}"
printf '  python: none\n'
[ -z "${archive}" ] || printf '  tarball: %s\n' "${archive}"
