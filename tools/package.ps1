# Build Tidepool's installer: tidepool-setup-<version>.exe, one file with the
# programs and licences packed in (crates/setup). Builds the release
# programs first, at below-normal priority.
#
#   tools\package.ps1                         # builds into target\release
#   tools\package.ps1 -TargetDir target\diag  # into target\diag\release instead
#
# A Tidepool running from the target folder locks its programs; close it
# first (or build into another target folder).
param([string]$TargetDir = "target", [switch]$NoBuild)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root
$bin = Join-Path $root "$TargetDir\release"

if (-not $NoBuild) {
    # The programs name source files in panic messages, and dependencies'
    # files are under Cargo's folder in the user profile: a plain release
    # build carries the builder's Windows user name hundreds of times. Map
    # those folders to neutral names (the last matching mapping wins). This
    # also means a plain `cargo build --release` into the same folder
    # rebuilds everything afterwards.
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
    $flags = @()
    if ($env:CARGO_ENCODED_RUSTFLAGS) { $flags += $env:CARGO_ENCODED_RUSTFLAGS -split [char]0x1f }
    elseif ($env:RUSTFLAGS) { $flags += $env:RUSTFLAGS -split '\s+' | Where-Object { $_ } }
    $flags += "--remap-path-prefix=$($env:USERPROFILE)=/home"
    $flags += "--remap-path-prefix=$cargoHome=/cargo"
    $flags += "--remap-path-prefix=$root=/tidepool"
    $before = $env:CARGO_ENCODED_RUSTFLAGS
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
    try {
        cmd /c "start /belownormal /b /wait cargo build --release --target-dir `"$TargetDir`" -p tidepool-ui -p tidepool-engined -p tidepool-plughost -p tidepool-setup 2>&1" | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "the build failed" }
    } finally { $env:CARGO_ENCODED_RUSTFLAGS = $before }
}

# Nothing from the builder's user profile may ship: stop if its path is
# still in a program.
foreach ($f in "tidepool.exe", "tidepool-engine.exe", "tidepool-plugin.exe", "tidepool-setup.exe") {
    if (Select-String -Path (Join-Path $bin $f) -Pattern $env:USERPROFILE -SimpleMatch -Quiet) {
        throw "$f contains a path from the user profile (built with -NoBuild, or by plain cargo?)"
    }
}

$version = (Select-String -Path "$root\Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$stage = Join-Path $bin "package\files"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force -Confirm:$false }
New-Item -ItemType Directory $stage | Out-Null
foreach ($f in "tidepool.exe", "tidepool-engine.exe", "tidepool-plugin.exe") {
    Copy-Item (Join-Path $bin $f) $stage
}
foreach ($f in "LICENSE-MIT", "LICENSE-APACHE") {
    Copy-Item (Join-Path $root $f) $stage
}
# RNNoise's BSD notice must ship with the programs (README, Licences).
Copy-Item (Join-Path $root "crates\rnnoise\LICENSE") (Join-Path $stage "LICENSE-rnnoise")

$out = Join-Path $bin "package\tidepool-setup-$version.exe"
& (Join-Path $bin "tidepool-setup.exe") --pack $stage $out | Out-Host
if ($LASTEXITCODE -ne 0) { throw "packing failed" }
$hash = (Get-FileHash $out -Algorithm SHA256).Hash.ToLower()
"SHA-256 $hash"
