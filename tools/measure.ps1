# Measures memory and CPU of Portius when idle with one open SSH session.
#
# Requirements:
#   cargo build --release -p portius --features dev-tools
#   docker compose -f test/ssh-server/compose.yaml up -d --build
#
# Usage:  powershell -NoProfile -File tools\measure.ps1
# The autopilot creates a demo vault in a temp folder, connects to the test server
# and keeps the session open. Measuring only happens while the session is held.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root "target\release\portius.exe"
if (-not (Test-Path $exe)) { throw "Release build missing: $exe" }

$envFile = Join-Path $root "test\ssh-server\.env"
$pw = (Get-Content $envFile | Where-Object { $_ -match '^TEST_SSH_PASSWORD=' }) -replace '^TEST_SSH_PASSWORD=', ''
if (-not $pw) { throw "TEST_SSH_PASSWORD missing in $envFile" }

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("portius-measure-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path "$tmp\data", "$tmp\shots" | Out-Null

$env:PORTIUS_DATA_DIR = "$tmp\data"
$env:PORTIUS_AUTOPILOT = "$tmp\shots"
$env:PORTIUS_AUTOPILOT_HOLD = "40"
$env:TEST_SSH_PASSWORD = $pw
try {
    $p = Start-Process $exe -PassThru
    $start = Get-Date
    # Wait until the session is up (the terminal screenshot exists)
    while (-not (Test-Path "$tmp\shots\06-terminal.bmp")) {
        if (((Get-Date) - $start).TotalSeconds -gt 30) { throw "The session did not start" }
        Start-Sleep -Milliseconds 300
    }
    Start-Sleep 5   # let things settle

    $cores = [Environment]::ProcessorCount
    $p.Refresh(); $cpu0 = $p.TotalProcessorTime.TotalMilliseconds; $t0 = Get-Date
    Start-Sleep 20
    $p.Refresh(); $cpu1 = $p.TotalProcessorTime.TotalMilliseconds; $t1 = Get-Date

    $private = $p.PrivateMemorySize64 / 1MB
    $ws = $p.WorkingSet64 / 1MB
    # "Memory (private working set)" as in Task Manager
    # (CIM instead of Get-Counter: counter names are translated on non-English Windows)
    $perf = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$($p.Id)"
    $wsPrivate = if ($perf) { $perf.WorkingSetPrivate / 1MB } else { [double]::NaN }
    $cpuPct = ($cpu1 - $cpu0) / ((($t1 - $t0).TotalMilliseconds) * $cores) * 100
    $threads = $p.Threads.Count

    "Private working set (Task Manager): {0:N1} MB" -f $wsPrivate
    "Private bytes (commit):             {0:N1} MB" -f $private
    "Working set total:                  {0:N1} MB" -f $ws
    "CPU when idle (20 s, all cores):    {0:N2} %" -f $cpuPct
    "Threads:                            $threads"
    "Size of the exe:                    {0:N1} MB" -f ((Get-Item $exe).Length / 1MB)
}
finally {
    if ($p -and -not $p.HasExited) { Stop-Process -Id $p.Id -Force }
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    Remove-Item Env:PORTIUS_DATA_DIR, Env:PORTIUS_AUTOPILOT, Env:PORTIUS_AUTOPILOT_HOLD, Env:TEST_SSH_PASSWORD -ErrorAction SilentlyContinue
}
