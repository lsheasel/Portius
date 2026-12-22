# Builds the Portius setup: first the app, uninstaller and updater,
# then the setup that carries all three. Result:
#   dist\Portius Setup <Version>.exe
#
# New versions land in the same folder. The updater of the installed app
# looks there (or in the folder it was last installed from) for newer
# setups. To bump the version: Cargo.toml, [workspace.package] version.
#
# Run from the project folder:  powershell -ExecutionPolicy Bypass -File tools\build-setup.ps1

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path "Cargo.toml" -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $version) { throw "Version not found in Cargo.toml." }
Write-Host "Portius $version"

function Invoke-Cargo([string[]]$CargoArgs) {
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo $($CargoArgs -join ' ') failed." }
}

Write-Host "1/3  Building the app"
Invoke-Cargo @("build", "--release", "-p", "portius")

Write-Host "2/3  Building the uninstaller and updater"
Remove-Item Env:PORTIUS_PAYLOAD_DIR -ErrorAction SilentlyContinue
Invoke-Cargo @("build", "--release", "-p", "portius-setup", "--bin", "uninstall", "--bin", "updater")

Write-Host "3/3  Building the setup with all three programs"
$env:PORTIUS_PAYLOAD_DIR = (Resolve-Path "target\release").Path
try {
    Invoke-Cargo @("build", "--release", "-p", "portius-setup", "--bin", "setup")
} finally {
    Remove-Item Env:PORTIUS_PAYLOAD_DIR -ErrorAction SilentlyContinue
}

New-Item -ItemType Directory -Force -Path "dist" | Out-Null
$out = Join-Path "dist" "Portius Setup $version.exe"
Copy-Item "target\release\setup.exe" $out -Force
$size = [math]::Round((Get-Item $out).Length / 1MB, 1)
Write-Host "Done: $out ($size MB)"
