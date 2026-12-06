#Requires -Version 5.1
<#
.SYNOPSIS
    Stage Weave's single-folder Windows bundle from a built `rust/target`.

.DESCRIPTION
    The bundle is the thing the installers wrap, and the thing a user can run in
    place:

        <bundle>/
          weave.exe                 compiled from `weave-gpui` (--features silk,plugins-wasm)
          weave-dev.exe             compiled from `weave-dev`
          sidecars/
            sidecars.json           copied from packaging/sidecars.json when present
            silk-onnx-serve.exe     only when -OnnxServe is given
          LICENSES/                 copied from the repo's LICENSES/
          LICENSE                   AGPL-3.0-only
          README.txt                quickstart + sidecar install

    Zero Python is bundled: nothing here copies an interpreter, `python*.dll` or a
    `.py` file, and the script fails if one appears in the output (M8). `uv` fetches
    an isolated worker environment only if a user installs a legacy `.py` plugin.

    Runs on Windows PowerShell 5.1: no `&&`, no `??`, no ternary.

.PARAMETER Version
    Version stamped into README.txt and the portable archive's file name.

.PARAMETER TargetDir
    Directory holding the built binaries (default `rust/target/release`). Relative
    paths are resolved from the repo root.

.PARAMETER OutDir
    Bundle directory to create (default `dist/weave-windows-x86_64`). Relative
    paths are resolved from the repo root.

.PARAMETER OnnxServe
    Path to a built `silk-onnx-serve.exe` (or to the folder holding it) to copy
    into `sidecars/`. Optional: the sidecar is a separate native binary and never
    linked into `weave.exe` (Standing Rule 3).

.PARAMETER Sign
    Authenticode-sign the staged binaries with the certificate in
    `WINDOWS_CERT_PFX` (password in `WINDOWS_CERT_PASSWORD`). Never fails a local
    build: with no certificate in the environment it says so and carries on
    unsigned, which is what a PR run wants.

.PARAMETER SmokeTest
    Run `weave-dev.exe --help` and `weave.exe --help` from the staged folder with
    every Python directory removed from `PATH`, so a bundle that quietly needs an
    interpreter fails here instead of on a user's machine.

.PARAMETER Zip
    Also write the portable `.zip` beside the bundle.

.PARAMETER Force
    Replace an existing `-OutDir`.

.EXAMPLE
    pwsh -NoProfile -File packaging/stage.ps1 -Version 1.0.0 -SmokeTest -Zip

.EXAMPLE
    powershell -NoProfile -File packaging\stage.ps1 -Sign -SmokeTest
#>
[CmdletBinding()]
param(
    [string]$Version = "0.0.0-dev",
    [string]$TargetDir = "rust/target/release",
    [string]$OutDir = "dist/weave-windows-x86_64",
    [string]$OnnxServe = "",
    [switch]$Sign,
    [switch]$SmokeTest,
    [switch]$Zip,
    [switch]$Force
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$AppName = "weave"
$Target = "windows-x86_64"

function Resolve-RepoPath {
    param([string]$Path)
    if ([System.IO.Path]::IsPathRooted($Path)) { return $Path }
    return (Join-Path $RepoRoot $Path)
}

function Write-Step {
    param([string]$Text)
    Write-Host "==> $Text"
}

function Get-PythonFreePath {
    # Every PATH entry whose name mentions Python goes, and so does any that
    # actually holds an interpreter: uv and pip shims live in folders such as
    # `.localin`, whose name says nothing. The smoke test cannot borrow an
    # interpreter the bundle does not ship, whether by name or by contents.
    $kept = @()
    foreach ($entry in ($env:PATH -split ";")) {
        if (-not $entry) { continue }
        if ($entry -match "(?i)python") { continue }
        if (Test-Path -LiteralPath (Join-Path $entry "python.exe")) { continue }
        if (Test-Path -LiteralPath (Join-Path $entry "python3.exe")) { continue }
        $kept += $entry
    }
    return ($kept -join ";")
}

function Get-SignToolPath {
    $found = Get-Command "signtool.exe" -ErrorAction SilentlyContinue
    if ($found) { return $found.Source }

    $roots = @()
    if (${env:ProgramFiles(x86)}) { $roots += (Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin") }
    if ($env:ProgramFiles) { $roots += (Join-Path $env:ProgramFiles "Windows Kits\10\bin") }
    $candidates = @()
    foreach ($root in $roots) {
        if (-not (Test-Path -PathType Container $root)) { continue }
        $candidates += @(Get-ChildItem -Path $root -Directory -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending |
            ForEach-Object {
                $exe = Join-Path $_.FullName "x64\signtool.exe"
                if (Test-Path -PathType Leaf $exe) { $exe }
            })
    }
    if ($candidates.Count -gt 0) { return $candidates[0] }
    return $null
}

function Invoke-SignFile {
    param(
        [string]$SignTool,
        [string]$Thumbprint,
        [string]$File
    )
    $timestamp = $env:WINDOWS_TIMESTAMP_URL
    if (-not $timestamp) { $timestamp = "http://timestamp.digicert.com" }

    $arguments = @("sign", "/sha1", $Thumbprint, "/fd", "SHA256", "/td", "SHA256", "/tr", $timestamp, $File)
    & $SignTool @arguments
    if ($LASTEXITCODE -ne 0) { throw "signtool sign failed for $File (exit $LASTEXITCODE)" }
}

# ---------------------------------------------------------------- validation --
Write-Step "staging Weave $Version for $Target"

$TargetDir = Resolve-RepoPath $TargetDir
$OutDir = Resolve-RepoPath $OutDir

$WeaveSource = Join-Path $TargetDir "weave-gpui.exe"
$DevSource = Join-Path $TargetDir "weave-dev.exe"

foreach ($required in @($WeaveSource, $DevSource)) {
    if (-not (Test-Path -PathType Leaf $required)) {
        throw "missing $required. Build first: cargo build --release -p weave-gpui --features silk,plugins-wasm -p weave-dev"
    }
}

$LicenseFile = Join-Path $RepoRoot "LICENSE"
$LicensesDir = Join-Path $RepoRoot "LICENSES"
if (-not (Test-Path -PathType Leaf $LicenseFile)) { throw "missing $LicenseFile" }
if (-not (Test-Path -PathType Container $LicensesDir)) { throw "missing $LicensesDir" }

$OnnxSource = $null
if ($OnnxServe) {
    $provided = Resolve-RepoPath $OnnxServe
    if (Test-Path -PathType Container $provided) {
        $provided = Join-Path $provided "silk-onnx-serve.exe"
    }
    if (-not (Test-Path -PathType Leaf $provided)) {
        throw "-OnnxServe was given but $OnnxServe does not hold silk-onnx-serve.exe"
    }
    $OnnxSource = $provided
}

if (Test-Path $OutDir) {
    if (-not $Force) { throw "$OutDir already exists; pass -Force to replace it." }
    Remove-Item -Recurse -Force $OutDir
}

# ------------------------------------------------------------------- staging --
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$SidecarsDir = Join-Path $OutDir "sidecars"

Write-Step "weave.exe <- $WeaveSource"
Copy-Item -Path $WeaveSource -Destination (Join-Path $OutDir "weave.exe") -Force

Write-Step "weave-dev.exe <- $DevSource"
Copy-Item -Path $DevSource -Destination (Join-Path $OutDir "weave-dev.exe") -Force

# The sidecar folder is created whether or not it holds anything: Silk discovers
# sidecars in a `sidecars/` folder beside the executable, and the installer's
# opt-in download writes here.
New-Item -ItemType Directory -Force -Path $SidecarsDir | Out-Null

$SidecarManifest = Join-Path $PSScriptRoot "sidecars.json"
if (Test-Path -PathType Leaf $SidecarManifest) {
    Write-Step "sidecars/sidecars.json <- packaging/sidecars.json"
    Copy-Item -Path $SidecarManifest -Destination (Join-Path $SidecarsDir "sidecars.json") -Force
} else {
    Write-Host "    (no packaging/sidecars.json; skipping the pinned sidecar manifest)"
}

if ($OnnxSource) {
    Write-Step "sidecars/silk-onnx-serve.exe <- $OnnxSource"
    Copy-Item -Path $OnnxSource -Destination (Join-Path $SidecarsDir "silk-onnx-serve.exe") -Force
}

Write-Step "LICENSE, LICENSES/"
Copy-Item -Path $LicenseFile -Destination (Join-Path $OutDir "LICENSE") -Force
Copy-Item -Path $LicensesDir -Destination (Join-Path $OutDir "LICENSES") -Recurse -Force

$readme = @(
    "Weave $Version ($Target)",
    "",
    "No Python is bundled, and none is needed. The window and the CLI are native",
    "Rust binaries that evaluate graphs in process; uv fetches an isolated worker",
    "environment only if you install a legacy .py plugin of your own.",
    "",
    "  weave.exe        the Weave window (open a .weave file, or run it bare)",
    "  weave-dev.exe    the node developer CLI: scaffold, build, check, compile",
    "",
    "Sidecars (optional; they never load inside weave.exe):",
    "",
    "  weave-dev.exe sidecar install all --dir sidecars",
    "",
    "downloads the pinned llama-server (GGUF), silk-onnx-serve (ONNX, PDF) and okf",
    "release builds for this platform and verifies their SHA-256 checksums. See",
    "sidecars/sidecars.json for the exact pins. silk-onnx-serve.exe ships in this",
    "folder when the release was built with it.",
    "",
    "Licence: AGPL-3.0-only. See LICENSE and LICENSES/.",
    ""
)
Set-Content -Path (Join-Path $OutDir "README.txt") -Value $readme -Encoding ASCII

# ---------------------------------------------------------------- zero python --
# M8's invariant, checked rather than promised: no interpreter, no extension
# module, no site-packages tree.
Write-Step "checking for bundled Python"
$pythonFiles = @(Get-ChildItem -Path $OutDir -Recurse -File | Where-Object {
    $_.Extension -eq ".py" -or
    $_.Extension -eq ".pyc" -or
    $_.Extension -eq ".pyd" -or
    $_.Extension -eq ".pyo" -or
    $_.Name -like "python*" -or
    $_.Name -like "libpython*"
})
if ($pythonFiles.Count -gt 0) {
    $list = ($pythonFiles | ForEach-Object { $_.FullName }) -join [Environment]::NewLine
    throw "the bundle must not contain Python, but it holds:$([Environment]::NewLine)$list"
}
Write-Host "    zero Python files"

# -------------------------------------------------------------------- signing --
if ($Sign) {
    if (-not $env:WINDOWS_CERT_PFX -or -not $env:WINDOWS_CERT_PASSWORD) {
        Write-Host "    -Sign passed but WINDOWS_CERT_PFX/WINDOWS_CERT_PASSWORD are unset: staying unsigned"
    } else {
        $signTool = Get-SignToolPath
        if (-not $signTool) {
            throw "-Sign was requested but signtool.exe is not on PATH and no Windows Kits installation was found."
        }
        Write-Step "signing with $signTool"

        $securePassword = ConvertTo-SecureString -String $env:WINDOWS_CERT_PASSWORD -AsPlainText -Force
        $certificate = Import-PfxCertificate -FilePath $env:WINDOWS_CERT_PFX `
            -CertStoreLocation Cert:\CurrentUser\My -Password $securePassword -Exportable
        try {
            $binaries = @(Get-ChildItem -Path $OutDir -Recurse -File -Include "*.exe", "*.dll")
            foreach ($binary in $binaries) {
                Write-Host "    signing $($binary.Name)"
                Invoke-SignFile -SignTool $signTool -Thumbprint $certificate.Thumbprint -File $binary.FullName
            }
        } finally {
            Remove-Item -Path ("Cert:\CurrentUser\My\" + $certificate.Thumbprint) -Force -ErrorAction SilentlyContinue
        }
    }
}

# ---------------------------------------------------------------- smoke test --
if ($SmokeTest) {
    Write-Step "smoke test with Python removed from PATH"
    $savedPath = $env:PATH
    try {
        $env:PATH = Get-PythonFreePath
        if (Get-Command "python.exe" -ErrorAction SilentlyContinue) {
            throw "python.exe is still reachable with a scrubbed PATH; the smoke test would prove nothing"
        }

        $devOutput = & (Join-Path $OutDir "weave-dev.exe") --help
        if ($LASTEXITCODE -ne 0) { throw "weave-dev.exe --help exited $LASTEXITCODE" }
        if (-not ($devOutput -join "").Trim()) { throw "weave-dev.exe --help printed nothing" }

        $weaveOutput = & (Join-Path $OutDir "weave.exe") --help
        if ($LASTEXITCODE -ne 0) { throw "weave.exe --help exited $LASTEXITCODE" }
        if (-not ($weaveOutput -join "").Trim()) { throw "weave.exe --help printed nothing" }

        Write-Host "    weave-dev --help and weave --help both ran with no Python on PATH"
    } finally {
        $env:PATH = $savedPath
    }
}

# --------------------------------------------------------------------- archive --
$archive = $null
if ($Zip) {
    $archive = Join-Path (Split-Path -Parent $OutDir) ("weave-" + $Version + "-" + $Target + ".zip")
    if (Test-Path $archive) { Remove-Item -Force $archive }
    Write-Step "zip $archive"
    Compress-Archive -Path (Join-Path $OutDir "*") -DestinationPath $archive -CompressionLevel Optimal
    $hash = (Get-FileHash -Path $archive -Algorithm SHA256).Hash
    Write-Host "    SHA256 $hash"
}

# --------------------------------------------------------------------- report --
$files = @(Get-ChildItem -Path $OutDir -Recurse -File)
$bytes = 0
foreach ($file in $files) { $bytes += $file.Length }
$megabytes = [math]::Round($bytes / 1MB, 2)

Write-Host ""
Write-Host "staged $Version ($Target) in $OutDir"
Write-Host "  files:  $($files.Count)"
Write-Host "  size:   $megabytes MiB"
Write-Host "  python: none"
if ($archive) { Write-Host "  zip:    $archive" }
