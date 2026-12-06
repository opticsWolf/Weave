#!/usr/bin/env bash
# Build Weave's macOS disk image from the single-folder bundle packaging/stage.sh
# produced.
#
#   packaging/macos/build-dmg.sh --stage dist/weave-macos-aarch64 --version 1.0.0
#
# The bundle is the standard Weave.app:
#
#   Weave.app/Contents/
#     Info.plist                 packaging/macos/Info.plist, __VERSION__ filled in
#     MacOS/weave                `weave-gpui` renamed: CFBundleExecutable
#     MacOS/weave-dev            the node developer CLI
#     MacOS/sidecars/            sidecars.json and, when built, silk-onnx-serve
#     Resources/LICENSE, LICENSES/, README.txt
#
# Signing is opt-in and never fails an unsigned local or PR build. It happens
# when all of APPLE_CERT_P12, APPLE_CERT_PASSWORD, APPLE_TEAM_ID, APPLE_ID and
# APPLE_APP_PASSWORD are set:
#
#   codesign --deep --options runtime --timestamp --sign "$IDENTITY" Weave.app
#   xcrun notarytool submit ... --wait
#   xcrun stapler staple Weave.app
#   hdiutil create ... (the notarized bundle goes in, the ticket with it)
#
# No Python is bundled or required.
set -euo pipefail

stage=""
version="0.0.0-dev"
out_dir="dist"

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "${script_dir}/../.." && pwd)"

usage() {
    cat <<'EOF'
usage: packaging/macos/build-dmg.sh --stage DIR [options]

  --stage DIR     the staged bundle from packaging/stage.sh (required)
  --version V     version stamped into Info.plist and the .dmg name (default 0.0.0-dev)
  --out DIR       where to write the .dmg (default dist)
EOF
}

die() {
    printf 'build-dmg.sh: %s\n' "$*" >&2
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

[ "$(uname -s)" = "Darwin" ] || die "build-dmg.sh builds a .dmg, which needs macOS (hdiutil, codesign, xcrun)"
[ -n "${stage}" ] || die "--stage is required (run packaging/stage.sh first)"
command -v hdiutil >/dev/null 2>&1 || die "hdiutil not found"

case "$(uname -m)" in
    arm64|aarch64) bundle_arch="aarch64" ;;
    x86_64)        bundle_arch="x86_64" ;;
    *)             die "unsupported machine: $(uname -m)" ;;
esac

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

app="${out_dir}/Weave.app"
dmg="${out_dir}/weave-${version}-macos-${bundle_arch}.dmg"
contents="${app}/Contents"

step "assembling ${app}"
rm -rf -- "${app}"
mkdir -p -- "${contents}/MacOS" "${contents}/Resources"

install -m 0755 "${stage}/weave"     "${contents}/MacOS/weave"
install -m 0755 "${stage}/weave-dev" "${contents}/MacOS/weave-dev"
if [ -d "${stage}/sidecars" ]; then
    mkdir -p -- "${contents}/MacOS/sidecars"
    cp -a -- "${stage}/sidecars/." "${contents}/MacOS/sidecars/"
fi

install -m 0644 "${script_dir}/Info.plist" "${contents}/Info.plist"

for file in LICENSE README.txt; do
    [ -f "${stage}/${file}" ] || continue
    install -m 0644 "${stage}/${file}" "${contents}/Resources/${file}"
done
if [ -d "${stage}/LICENSES" ]; then
    cp -a -- "${stage}/LICENSES" "${contents}/Resources/LICENSES"
fi

# __VERSION__ is the plist's only placeholder: a release that ships it would
# register "1.0.0" as the bundle version on every user's disk, so refuse.
sed -i '' "s/__VERSION__/${version}/g" "${contents}/Info.plist"
if grep -q "__VERSION__" "${contents}/Info.plist"; then
    die "Info.plist still holds __VERSION__ after substitution"
fi

# ------------------------------------------------------------------- signing --
identity=""
if [ -n "${APPLE_CERT_P12:-}" ] && [ -n "${APPLE_CERT_PASSWORD:-}" ] &&
   [ -n "${APPLE_TEAM_ID:-}" ] && [ -n "${APPLE_ID:-}" ] && [ -n "${APPLE_APP_PASSWORD:-}" ]; then
    step "signing with the APPLE_CERT_P12 identity"

    keychain="${out_dir}/weave-signing.keychain-db"
    keychain_password="$(uuidgen)"
    security create-keychain -p "${keychain_password}" "${keychain}"
    security set-keychain-settings -lut 3600 "${keychain}"
    security unlock-keychain -p "${keychain_password}" "${keychain}"

    cert_path="${out_dir}/weave-signing.p12"
    # openssl rather than base64: macOS's base64 wants -D and varies by release,
    # and the secret may be a single line or wrapped.
    printf '%s' "${APPLE_CERT_P12}" | openssl base64 -d -out "${cert_path}"
    security import "${cert_path}" -k "${keychain}" -P "${APPLE_CERT_PASSWORD}" \
        -T /usr/bin/codesign -T /usr/bin/security
    security set-key-partition-list -S apple-tool:,apple: -k "${keychain_password}" "${keychain}" >/dev/null
    security list-keychains -d user -s "${keychain}" $(security list-keychains -d user | tr -d '"')

    identity="$(security find-identity -v -p codesigning "${keychain}" | awk '/"/{print $2; exit}')"
    [ -n "${identity}" ] || die "no code-signing identity in APPLE_CERT_P12"

    # --deep: the sidecars are separate executables inside MacOS/, and a
    # notarization that misses one is rejected outright.
    codesign --force --deep --options runtime --timestamp \
        --sign "${identity}" "${app}"
    codesign --verify --deep --strict --verbose=2 "${app}"

    step "notarizing (xcrun notarytool)"
    zip_for_notary="${out_dir}/weave-notarize.zip"
    rm -f -- "${zip_for_notary}"
    ditto -c -k --keepParent "${app}" "${zip_for_notary}"
    xcrun notarytool submit "${zip_for_notary}" \
        --apple-id "${APPLE_ID}" \
        --team-id "${APPLE_TEAM_ID}" \
        --password "${APPLE_APP_PASSWORD}" \
        --wait
    xcrun stapler staple "${app}"
    rm -f -- "${zip_for_notary}" "${cert_path}"

    security delete-keychain "${keychain}" || true
else
    printf '\n     no Apple signing secrets in the environment: leaving the bundle unsigned\n'
fi

# ----------------------------------------------------------------------- dmg --
step "hdiutil create ${dmg}"
rm -f -- "${dmg}"
hdiutil create -volname "Weave ${version}" \
    -srcfolder "${app}" \
    -ov -format UDZO \
    "${dmg}"

if [ -n "${identity}" ]; then
    step "signing the .dmg"
    codesign --force --timestamp --sign "${identity}" "${dmg}"
fi

if find "${app}" -type f \( -name '*.py' -o -name 'python*' -o -name 'libpython*' \) | grep -q .; then
    die "the bundle carries Python files; it must stay interpreter-free"
fi

# The .app is not an artefact: the .dmg is.
rm -rf -- "${app}"

printf '\nbuilt %s\n' "${dmg}"
shasum -a 256 "${dmg}" | awk '{print "SHA256 " $1}'
