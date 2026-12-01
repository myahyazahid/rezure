# Builds rezure-mcp.exe (the MCP bridge, src-tauri/mcp-bridge) and puts it
# where Tauri looks for a sidecar: src-tauri/binaries/rezure-mcp-<target triple>.exe.
#
# Run before a release build — `npm run tauri:release` does both. The sidecar
# is declared in src-tauri/tauri.bundle.conf.json rather than tauri.conf.json
# because tauri-build checks every `externalBin` on *every* cargo build: in the
# main config, `cargo check`/`cargo test` would fail on any machine that hadn't
# built the bridge first. The built file is not committed (see .gitignore).

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $root 'src-tauri\Cargo.toml'

$triple = (rustc -vV | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
if (-not $triple) { throw 'could not read the target triple from rustc -vV' }

cargo build --release -p rezure-mcp --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }

$built = Join-Path $root 'src-tauri\target\release\rezure-mcp.exe'
$dir = Join-Path $root 'src-tauri\binaries'
New-Item -ItemType Directory -Force $dir | Out-Null
$dest = Join-Path $dir "rezure-mcp-$triple.exe"
Copy-Item $built $dest -Force
Write-Host "rezure-mcp -> $dest"
