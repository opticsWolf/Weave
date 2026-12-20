# Packaging (M8)

Weave ships as **one folder** plus thin installers around it. The folder is the
whole product: the native window, the node developer CLI, the licence files and
an (empty until you ask) `sidecars/` directory. Every installer in this
directory wraps exactly that folder, so a `.zip`, a `.msi`, a `.deb` and a
`.dmg` can never disagree about what ships.

```text
weave-<platform>/
  weave[.exe]                 the window: `weave-gpui` (--features silk,plugins-wasm) renamed
  weave-dev[.exe]             the node developer CLI
  sidecars/
    sidecars.json             the pinned sidecar manifest, when packaging/sidecars.json is present
    silk-onnx-serve[.exe]     optional: only when the release built it
  LICENSES/                   third-party licences, copied from the repo
  LICENSE                     AGPL-3.0-only
  README.txt                  quickstart + how to install the sidecars
```

## Pinned plugin releases

`plugins.json` holds first-party release pairings and SHA-256 digests for
ZIP archives with `weave-plugin.toml` at the archive root. The catalog
starts empty and gains entries as compatible releases ship. The schema is
`plugins.schema.json`.

Run `python packaging/check-plugins.py` from the repository root to
validate the shipped catalog and print its pairing table. Pass fixture
catalog paths as arguments to check them using the same rules.

`weave-control plugins.install <publisher/id>` installs a pinned set in
`~/.weave/plugins/<publisher>/<id>/`. Use
`weave-control plugins.ensure <set> --plugins <root>` to install missing
requirements of a set. The host checks a pinned pairing again when it loads.

## Zero bundled Python

The standard bundle contains **no Python runtime, no interpreter DLL, no
`.py` file and no `site-packages`**: `weave` and `weave-dev` are native Rust
binaries, and the graph engine, the standard library and the numeric suites all
live inside them. Both staging scripts *enforce* this — they fail if a `.py`,
`python*` or `libpython*` file appears in the output — and CI re-checks it after
staging.

`uv` is the only thing that would ever fetch a worker environment, and only if a
user installs a **legacy `.py` plugin of their own**. That is an opt-in on the
user's machine, not something this packaging does: nothing here vendors `uv`, and
nothing here needs Python to build.

The heavy native runtimes stay in separate sidecars too (Standing Rule 3):
`llama-server` for GGUF, `silk-onnx-serve` for ONNX and document conversion.
They are discovered at runtime from `sidecars/` and are never linked into
`weave`, so a crashed GPU driver cannot take the window with it.

## Staging locally

Windows (Windows PowerShell 5.1 or PowerShell 7):

```powershell
cargo build --release -p weave-gpui --features silk,plugins-wasm
cargo build --release -p weave-dev
powershell -NoProfile -File packaging/stage.ps1 -Version 1.0.0 -SmokeTest -Zip
```

Linux and macOS:

```bash
cargo build --release -p weave-gpui --features silk,plugins-wasm
cargo build --release -p weave-dev
packaging/stage.sh --version 1.0.0 --smoke-test --tarball
```

Both default to `target/release` and `dist/weave-<platform>`, both take
`--onnx-serve` / `-OnnxServe` to copy a built `silk-onnx-serve` into
`sidecars/`, and both take a smoke-test switch that runs `weave-dev --help` and
`weave --help` **with every Python directory removed from `PATH`**. That is the
point of the switch: a bundle that quietly needs an interpreter fails on the
build machine instead of on a user's.

Useful flags: `-OutDir` / `--out-dir`, `-TargetDir` / `--target-dir`,
`-Force` / `--force` (replace an existing output folder), `--version`.

## Installers

### Windows

```powershell
# staged bundle first, then:
makensis /DVERSION=1.0.0 `
         /DSRCDIR=dist\weave-windows-x86_64 `
         /DOUTFILE=dist\weave-1.0.0-windows-x86_64-setup.exe `
         packaging\windows\weave.nsi

dotnet tool install --global wix --version 4.*
wix build -arch x64 -d SourceDir=dist\weave-windows-x86_64 -d Version=1.0.0 `
          -o dist\weave-1.0.0-windows-x86_64.msi packaging\windows\weave.wxs
```

`weave.nsi` (Modern UI 2, NSIS 3) installs into `$PROGRAMFILES64\Weave` for all
users or `$LOCALAPPDATA\Programs\Weave` with `/currentuser` (the default, no
admin prompt), registers the Start Menu entry, the `.weave` association, Add/Remove
Programs, and an optional section for putting the folder on the **user** `PATH`.
Its last section is the opt-in download — unchecked by default, so a standard
install runs no network code:

```powershell
weave-dev sidecar install all --dir "$INSTDIR\sidecars"
```

`weave.wxs` is the WiX v4 equivalent (same files, same association, machine-wide
`PATH` entry). Build it with `-arch x64`: the manifest targets
`ProgramFiles64Folder`.

### Linux

```bash
packaging/linux/build-deb.sh --stage dist/weave-linux-x86_64 --version 1.0.0
packaging/linux/build-appimage.sh --stage dist/weave-linux-x86_64 --version 1.0.0
```

`build-deb.sh` uses `dpkg-deb` and installs the binaries under
`/usr/lib/weave/` with symlinks in `/usr/bin/`, the desktop entry in
`/usr/share/applications/weave.desktop`, and a `Depends:` line for the runtime
libraries the window actually needs (`libvulkan1`, `libxkbcommon0`,
`libfontconfig1`, `libwayland-client0`, `libxcb1`, `libssl3`) — and no Python.

`build-appimage.sh` assembles a standard `Weave.AppDir` (`AppRun`,
`weave.desktop`, `usr/bin/weave`, `usr/bin/weave-dev`, `usr/bin/sidecars/`) and
invokes `appimagetool`. It fails with the install instructions when
`appimagetool` is not on `PATH` rather than pretending an `.AppImage` exists.

### macOS

```bash
packaging/macos/build-dmg.sh --stage dist/weave-macos-aarch64 --version 1.0.0
```

Builds `Weave.app` (`Contents/MacOS/weave`, `weave-dev`, `sidecars/`;
`Contents/Info.plist` with `__VERSION__` filled in; `Contents/Resources/LICENSE`,
`LICENSES/`, `README.txt`), signs and notarizes when the Apple secrets are
present, and packs the `.dmg` with `hdiutil`.

## Code signing

Signing is **opt-in and never fails an unsigned local or PR build**: with no
certificate in the environment the scripts say so and produce unsigned
artefacts.

| Platform | Variables | Effect |
|---|---|---|
| Windows | `WINDOWS_CERT_PFX`, `WINDOWS_CERT_PASSWORD` | Authenticode `signtool` over `weave.exe`, `weave-dev.exe`, `silk-onnx-serve.exe`, then the NSIS `.exe` and the `.msi` |
| Windows | `WINDOWS_TIMESTAMP_URL` (optional) | RFC 3161 timestamp server, default `http://timestamp.digicert.com` |
| macOS | `APPLE_CERT_P12`, `APPLE_CERT_PASSWORD`, `APPLE_TEAM_ID`, `APPLE_ID`, `APPLE_APP_PASSWORD` | `codesign --deep --options runtime`, `xcrun notarytool submit --wait`, `xcrun stapler staple`, then signs the `.dmg` |

`stage.ps1 -Sign` reads the two Windows variables; the release workflow signs the
installers themselves in a separate step because they do not exist yet when the
bundle is staged. The release workflow gets these from repository secrets of the
same names.

## Pinned sidecar manifest

`packaging/sidecars.json` is the manifest of tested `llama-server`
(CUDA 12 / Vulkan / CPU) and `okf` release tags with SHA-256 checksums. It is
copied into `sidecars/` next to the binaries, and both the NSIS opt-in section
and `weave-dev sidecar install all` read it:

```bash
weave-dev sidecar install all --dir sidecars     # download + verify the pins
weave-dev sidecar verify --json                  # what is present, and whether it matches
```

Every row pins the SHA-256 of the archive that release publishes for that
platform, so `weave-dev sidecar verify --strict` is clean and a release can
block on it; a row left at `PENDING_PIN` fails `--strict` and is refused before
anything is downloaded, never installed. `llama-server` is pinned for
`windows-x86_64`, `linux-x86_64`, `macos-aarch64` and `macos-x86_64`, and `okf`
for the three platforms upstream publishes it for (there is no `macos-x86_64`
`okf` archive).

Users never hunt for a matching build; a release never guesses. The manifest is
generated and pinned by the sidecar worker, not by hand — do not edit it to make
a download succeed.

## CI

`.github/workflows/rust-ci.yml` runs on `windows-latest`, `ubuntu-latest` and
`macos-latest`:

- `rust-matrix`: clippy (`weave-dev`, `weave-silk`, `weave-silk --features gpui`),
  the headless kernel/control/view suites, `weave-dev --lib --test compile`, the
  GPUI shell tests (`weave-silk --features gpui`, `weave-gpui --test app_shell`,
  `weave-gpui --features silk --test silk_app_shell`), and the dependency
  hygiene gates (`cargo tree --prefix none` with anchored crate-name regexes, so
  `wasmtime-…` cannot false-positive a ban on `ort`).
- `compiler-gates`: the M7 compiler end-to-end suites (`compile_m7`,
  `compile_m7_1`, `compile_m7_2`), `bash -n` over the shell scripts, a PowerShell
  5.1 parser check of `stage.ps1`, and a real staging dry run on both platforms
  that stages a folder, smoke-tests it and stages it again.

`.github/workflows/release.yml` builds `weave` and `weave-dev` for
`windows-x86_64`, `linux-x86_64` and `macos-aarch64`, stages the bundle, runs the
Python-free smoke test (`weave-dev --help`, `weave-dev sidecar verify --json`,
`weave --help`), builds the installers, publishes `SHA256SUMS.txt` and attaches
everything to the GitHub Release on a `v*` tag.
