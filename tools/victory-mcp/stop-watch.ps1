# SPDX-License-Identifier: GPL-3.0-or-later
# victory-mcp: the STOP-RUN watcher for a session started by launch_session
# (Play-*.cmd has none of its own), after play-coolfox\Flip-run.ps1: waits for
# the game to come up (60 s), then every 2 s: STOP-RUN -> the file is removed
# and the game ended; the game gone -> done. At most 3 hours. Never leaves
# STOP-RUN behind (it would stop the next rig run at once).
param([string]$Work)
$stop = Join-Path $Work 'play-coolfox\STOP-RUN'
function Game { @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -match '^victory(-|$)' }) }
$t0 = Get-Date
while ((Game).Count -eq 0) {
    if ((New-TimeSpan $t0 (Get-Date)).TotalSeconds -gt 60) { exit 0 }
    Start-Sleep 2
}
while ((New-TimeSpan $t0 (Get-Date)).TotalHours -lt 3) {
    if (Test-Path $stop) {
        Remove-Item $stop -Force -ErrorAction SilentlyContinue
        Game | Stop-Process -Force -ErrorAction SilentlyContinue
        break
    }
    if ((Game).Count -eq 0) { break }
    Start-Sleep 2
}
