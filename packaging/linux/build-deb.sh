#!/usr/bin/env bash
# Build Weave's Debian package from the single-folder bundle packaging/stage.sh
# produced.
#
#   packaging/linux/build-deb.sh --stage dist/weave-linux-x86_64 --version 1.0.0
#
# Layout (FHS, the binaries are not on the default loader path):
#
#   /usr/lib/weave/weave, weave-dev, sidecars/, LICENSES/, LICENSE, README.txt
#   /usr/bin/weave, /usr/bin/weave-dev          symlinks into /usr/lib/weave
#   /usr/share/applications/weave.desktop
#   /usr/share/doc/weave/copyright, README.txt
#
# No Python is listed as a dependency and none is shipped: the binaries are
# native Rust, and `uv` would only ever appear if a user installs a legacy .py
# plugin of their own.
set -euo pipefail

stage=""
version="0.0.0-dev"
arch="amd64"
out_dir="dist"
maintainer="opticsWolf <opticsWolf@users.noreply.github.com>"

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "${script_dir}/../.." && pwd)"

usage() {
    cat <<'EOF'
usage: packaging/linux/build-deb.sh --stage DIR [options]

  --stage DIR     the staged bundle from packaging/stage.sh (required)
  --version V     package version (default 0.0.0-dev)
  --arch ARCH     Debian architecture (default amd64)
  --out DIR       where to write the .deb (default dist)
  --maintainer M  Maintainer field (default opticsWolf)
EOF
}

die() {
    printf 'build-deb.sh: %s\n' "$*" >&2
    exit 1
}

step() {
    printf '\n==> %s\n' "$*"
}

while [ $# -gt 0 ]; do
    case "$1" in
        --stage)      stage="${2:?--stage needs a value}"; shift 2 ;;
        --version)    version="${2:?--version needs a value}"; shift 2 ;;
        --arch)       arch="${2:?--arch needs a value}"; shift 2 ;;
        --out)        out_dir="${2:?--out needs a value}"; shift 2 ;;
        --maintainer) maintainer="${2:?--maintainer needs a value}"; shift 2 ;;
        -h|--help)    usage; exit 0 ;;
        *)            die "unknown argument: $1 (try --help)" ;;
    esac
done

[ -n "${stage}" ] || die "--stage is required (run packaging/stage.sh first)"
command -v dpkg-deb >/dev/null 2>&1 || die "dpkg-deb not found: install dpkg (Debian/Ubuntu) or its port for this host"

resolve() {
    case "$1" in
        /*) printf '%s' "$1" ;;
        *)  printf '%s/%s' "${repo_root}" "$1" ;;
    esac
}

stage="$(resolve "${stage}")"
out_dir="$(resolve "${out_dir}")"

[ -d "${stage}" ] || die "no staged bundle at ${stage}"
[ -x "${stage}/weave" ]    || die "${stage}/weave is missing; re-run packaging/stage.sh"
[ -x "${stage}/weave-dev" ] || die "${stage}/weave-dev is missing; re-run packaging/stage.sh"

pkg_root="${out_dir}/weave-deb"
deb="${out_dir}/weave_${version}_${arch}.deb"

step "assembling ${pkg_root}"
rm -rf -- "${pkg_root}"
mkdir -p -- \
    "${pkg_root}/DEBIAN" \
    "${pkg_root}/usr/lib/weave" \
    "${pkg_root}/usr/bin" \
    "${pkg_root}/usr/share/applications" \
    "${pkg_root}/usr/share/doc/weave"

install -m 0755 "${stage}/weave"     "${pkg_root}/usr/lib/weave/weave"
install -m 0755 "${stage}/weave-dev" "${pkg_root}/usr/lib/weave/weave-dev"
ln -s -f ../lib/weave/weave     "${pkg_root}/usr/bin/weave"
ln -s -f ../lib/weave/weave-dev "${pkg_root}/usr/bin/weave-dev"

if [ -d "${stage}/sidecars" ]; then
    mkdir -p -- "${pkg_root}/usr/lib/weave/sidecars"
    cp -a -- "${stage}/sidecars/." "${pkg_root}/usr/lib/weave/sidecars/"
fi
if [ -d "${stage}/LICENSES" ]; then
    cp -a -- "${stage}/LICENSES" "${pkg_root}/usr/lib/weave/LICENSES"
    cp -a -- "${stage}/LICENSES" "${pkg_root}/usr/share/doc/weave/LICENSES"
fi
for file in LICENSE README.txt; do
    [ -f "${stage}/${file}" ] || continue
    install -m 0644 "${stage}/${file}" "${pkg_root}/usr/lib/weave/${file}"
done
[ -f "${stage}/LICENSE" ] && install -m 0644 "${stage}/LICENSE" "${pkg_root}/usr/share/doc/weave/copyright"
[ -f "${stage}/README.txt" ] && install -m 0644 "${stage}/README.txt" "${pkg_root}/usr/share/doc/weave/README.txt"

install -m 0644 "${script_dir}/weave.desktop" "${pkg_root}/usr/share/applications/weave.desktop"

installed_kb="$(du -sk -- "${pkg_root}/usr" | cut -f1)"

step "writing DEBIAN/control"
cat > "${pkg_root}/DEBIAN/control" <<EOF
Package: weave
Version: ${version}
Section: science
Priority: optional
Architecture: ${arch}
Maintainer: ${maintainer}
Installed-Size: ${installed_kb}
Depends: libc6 (>= 2.35), libvulkan1, libxkbcommon0, libfontconfig1, libwayland-client0, libwayland-cursor0, libxcb1, libssl3
Homepage: https://github.com/opticsWolf/Weave
Description: Native node-graph workflow window and developer CLI
 Weave builds and runs workflows as node graphs. This package carries the
 native window (weave), the node developer CLI (weave-dev) and, when the
 release included it, the silk-onnx-serve sidecar.
 .
 No Python runtime is bundled or required. The graph engine, the standard
 library and the numeric suites are native Rust; uv would fetch an isolated
 worker environment only if you install a legacy .py plugin of your own.
 .
 The heavy inference runtimes stay in separate sidecars: llama-server for GGUF
 models and silk-onnx-serve for ONNX and document conversion.
EOF

# The maintainer scripts keep dpkg honest about the .desktop cache and the
# alternative-like symlinks (both live in the package itself, so there is
# nothing to do beyond refreshing the menu cache).
cat > "${pkg_root}/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
exit 0
EOF
cat > "${pkg_root}/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
exit 0
EOF
chmod 0755 "${pkg_root}/DEBIAN/postinst" "${pkg_root}/DEBIAN/postrm"
chmod 0644 "${pkg_root}/DEBIAN/control"

step "dpkg-deb --build ${deb}"
dpkg-deb --build --root-owner-group "${pkg_root}" "${deb}"

step "verifying the package"
dpkg-deb --info "${deb}" | sed 's/^/    /'
if dpkg-deb --contents "${deb}" | grep -Ei '(\.py$|python)' >/dev/null; then
    die "the .deb carries Python files; the bundle must stay interpreter-free"
fi
# The staging tree is not an artefact: the .deb is.
rm -rf -- "${pkg_root}"

printf '\nbuilt %s\n' "${deb}"
if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${deb}" | awk '{print "SHA256 " $1}'
fi
