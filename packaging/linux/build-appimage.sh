#!/usr/bin/env bash
# Build Weave's AppImage from the single-folder bundle packaging/stage.sh
# produced.
#
#   packaging/linux/build-appimage.sh --stage dist/weave-linux-x86_64 --version 1.0.0
#
# The AppDir is the standard layout:
#
#   Weave.AppDir/
#     AppRun                       execs usr/bin/weave
#     weave.desktop                the same entry the .deb installs
#     usr/bin/weave, weave-dev
#     usr/bin/sidecars/
#     usr/share/applications/weave.desktop
#     usr/share/doc/weave/...
#
# appimagetool is not vendored: this fails with the install instructions rather
# than pretending the .AppImage exists. No Python is bundled or required.
set -euo pipefail

stage=""
version="0.0.0-dev"
out_dir="dist"

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "${script_dir}/../.." && pwd)"

usage() {
    cat <<'EOF'
usage: packaging/linux/build-appimage.sh --stage DIR [options]

  --stage DIR     the staged bundle from packaging/stage.sh (required)
  --version V     version in the AppImage's file name (default 0.0.0-dev)
  --out DIR       where to write the .AppImage (default dist)
EOF
}

die() {
    printf 'build-appimage.sh: %s\n' "$*" >&2
    exit 1
}

step() {
    printf '\n==> %s\n' "$*"
}

while [ $# -gt 0 ]; do
    case "$1" in
        --stage)   stage="${2:?--stage needs a value}"; shift 2 ;;
        --version) version="${2:?--version needs a value}"; shift 2 ;;
        --out)     out_dir="${2:?--out needs a value}"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *)         die "unknown argument: $1 (try --help)" ;;
    esac
done

[ -n "${stage}" ] || die "--stage is required (run packaging/stage.sh first)"

case "$(uname -m)" in
    x86_64|amd64) appimage_arch="x86_64" ;;
    aarch64|arm64) appimage_arch="aarch64" ;;
    *) die "unsupported machine for an AppImage: $(uname -m)" ;;
esac

if ! command -v appimagetool >/dev/null 2>&1; then
    die "appimagetool not found. Install it first:
  # continuous build, no root:
  curl -fsSL -o ~/.local/bin/appimagetool \\
    https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
  chmod +x ~/.local/bin/appimagetool
  # or: sudo apt-get install appimagetool, or use the release's own .AppImage
The AppDir below is complete either way; appimagetool only packs it."
fi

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

appdir="${out_dir}/Weave.AppDir"
appimage="${out_dir}/weave-${version}-linux-${appimage_arch}.AppImage"

step "assembling ${appdir}"
rm -rf -- "${appdir}"
mkdir -p -- \
    "${appdir}/usr/bin" \
    "${appdir}/usr/share/applications" \
    "${appdir}/usr/share/doc/weave" \
    "${appdir}/usr/share/icons/hicolor/scalable/apps"

install -m 0755 "${stage}/weave"     "${appdir}/usr/bin/weave"
install -m 0755 "${stage}/weave-dev" "${appdir}/usr/bin/weave-dev"

if [ -d "${stage}/sidecars" ]; then
    mkdir -p -- "${appdir}/usr/bin/sidecars"
    cp -a -- "${stage}/sidecars/." "${appdir}/usr/bin/sidecars/"
fi
if [ -d "${stage}/LICENSES" ]; then
    cp -a -- "${stage}/LICENSES" "${appdir}/usr/share/doc/weave/LICENSES"
fi
for file in LICENSE README.txt; do
    [ -f "${stage}/${file}" ] || continue
    install -m 0644 "${stage}/${file}" "${appdir}/usr/share/doc/weave/${file}"
    install -m 0644 "${stage}/${file}" "${appdir}/${file}"
done

install -m 0644 "${script_dir}/weave.desktop" "${appdir}/usr/share/applications/weave.desktop"
# appimagetool insists on a top-level .desktop next to AppRun.
install -m 0644 "${script_dir}/weave.desktop" "${appdir}/weave.desktop"

cat > "${appdir}/AppRun" <<'EOF'
#!/bin/sh
# AppImage entry point: run the window that lives inside the image.
HERE="$(dirname "$(readlink -f "$0")")"
exec "${HERE}/usr/bin/weave" "$@"
EOF
chmod 0755 "${appdir}/AppRun"

step "appimagetool ${appimage}"
rm -f -- "${appimage}"
# --no-appstream: Weave ships no AppStream metadata yet, and appimagetool fails
# the build when it cannot find any.
ARCH="${appimage_arch}" appimagetool --no-appstream "${appdir}" "${appimage}"

[ -x "${appimage}" ] || die "appimagetool did not write ${appimage}"
if find "${appdir}" -type f \( -name '*.py' -o -name 'python*' -o -name 'libpython*' \) | grep -q .; then
    die "the AppDir carries Python files; the bundle must stay interpreter-free"
fi

# The AppDir is not an artefact: the .AppImage is.
rm -rf -- "${appdir}"

printf '\nbuilt %s\n' "${appimage}"
if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${appimage}" | awk '{print "SHA256 " $1}'
fi
