# Starts Portius in the development setup: a separate data folder dev-data\,
# fast Argon2 parameters. Your real vault in %APPDATA% stays untouched.
$root = Split-Path -Parent $PSScriptRoot
$env:PORTIUS_DATA_DIR = Join-Path $root "dev-data"
$env:PORTIUS_TEST_FAST_KDF = "1"
New-Item -ItemType Directory -Force -Path $env:PORTIUS_DATA_DIR | Out-Null
Push-Location $root
try { cargo run -p portius } finally { Pop-Location }
