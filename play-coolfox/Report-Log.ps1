# Report-Log.ps1 - makes a short report from the newest VIctory run for the developers.
# Usage: run Report-Log.cmd (next to this file). Writes victory-report.txt next to the run's log
# and copies it to your Desktop. Contains no personal data except your hardware names.
param([string]$RunDir = "")
$ErrorActionPreference = "SilentlyContinue"
$work = Split-Path -Parent $PSScriptRoot
if (-not $RunDir) {
    $RunDir = Get-ChildItem (Join-Path $work "bvh-runs") -Directory |
        Where-Object { Test-Path (Join-Path $_.FullName "victory.log") } |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1 -ExpandProperty FullName
}
$log = Join-Path $RunDir "victory.log"
if (-not (Test-Path $log)) { Write-Host "No victory.log found under $work\bvh-runs"; exit 1 }
$esc = [char]27
$lines = Get-Content $log -ReadCount 0 | ForEach-Object { $_ -replace "$esc\[[0-9;]*m", "" }
$out = New-Object System.Collections.Generic.List[string]
function Add($s) { $out.Add($s) }
function Med($a) { if (-not $a -or $a.Count -eq 0) { return "-" }; $s = $a | Sort-Object; return [math]::Round($s[[int][math]::Floor($s.Count / 2)], 1) }

Add "== VIctory tester report =="
Add ("run folder: " + (Split-Path -Leaf $RunDir))
# hardware
$cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name
$ram = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 1)
$gpus = Get-CimInstance Win32_VideoController | ForEach-Object { "$($_.Name) (driver $($_.DriverVersion))" }
$pf = Get-CimInstance Win32_PageFileUsage | ForEach-Object { "$($_.Name) $($_.AllocatedBaseSize) MB" }
Add "CPU: $cpu"
Add "RAM: $ram GB"
Add ("GPU: " + ($gpus -join "; "))
Add ("pagefile: " + $(if ($pf) { $pf -join "; " } else { "none / system managed" }))
Add ""
# build and setup
foreach ($pat in @('^build ', '^console ', '^frame rate:', 'host pipeline library loaded', 'pipelines known from earlier runs', 'upscaling ')) {
    $m = $lines | Where-Object { $_ -match $pat } | Select-Object -First 1
    if ($m) { Add ($m.Trim() -replace '^\S+Z\s+INFO\s+\S+:\s+', '') }
}
$envf = Join-Path $RunDir "env.txt"
if (Test-Path $envf) {
    $keys = 'VICTORY_FRAMEGEN|VICTORY_BVH_BUILDER|VICTORY_FRAME_UNCAP|VICTORY_FILE_BUFFERED|VICTORY_WATCH_LARGE_XMEM|VICTORY_LATE_WAIT_LISTS|VICTORY_MOD_ADDRESSES'
    Get-Content $envf | Where-Object { $_ -match "^($keys)=" } | ForEach-Object { Add ("env " + ($_ -replace 'VICTORY_MOD_ADDRESSES=.*\\', 'VICTORY_MOD_ADDRESSES=...\')) }
}
Add ""
# frames in the world (4+ digit draws, nothing compiling)
$fr = foreach ($l in $lines) {
    if ($l -match '([0-9.]+) fps, ([0-9.]+) ms/frame \(([0-9.]+) preparing.*?; ([0-9.]+) on the GPU.*?, ([0-9]+) draws/frame.*?\(([0-9]+) being made\)') {
        [pscustomobject]@{ fps = [double]$matches[1]; ms = [double]$matches[2]; prep = [double]$matches[3]; gpu = [double]$matches[4]; draws = [int]$matches[5]; made = [int]$matches[6] }
    }
}
$world = $fr | Where-Object { $_.draws -ge 1000 -and $_.made -eq 0 }
$cold = $fr | Where-Object { $_.made -gt 0 }
Add ("frame lines: $($fr.Count) total, $($world.Count) in the world with nothing compiling, $($cold.Count) while pipelines were being made (max " + $(if ($cold) { ($cold | Measure-Object made -Maximum).Maximum } else { 0 }) + " at once)")
if ($world) {
    Add ("in-world median: " + (Med $world.fps) + " fps, " + (Med $world.ms) + " ms/frame, CPU prep " + (Med $world.prep) + " ms, GPU " + (Med $world.gpu) + " ms, draws " + (Med $world.draws))
    $sorted = $world.fps | Sort-Object
    Add ("in-world fps: worst 10% " + [math]::Round($sorted[[int][math]::Floor($sorted.Count / 10)], 1) + ", min " + $sorted[0] + ", max " + $sorted[-1])
}
$cw = $lines | Where-Object { $_ -match "the card's clock per frame" } | Select-Object -Last 1
if ($cw -match 'card about ([0-9]+)% busy') { Add "card busy (last): $($matches[1])%" }
Add ""
# memory
$mem = $lines | Where-Object { $_ -match 'memory in brief' }
$pfmax = 0; foreach ($m in $mem) { if ($m -match '([0-9]+) page faults/s') { $pfmax = [math]::Max($pfmax, [int]$matches[1]) } }
$lastmem = $mem | Select-Object -Last 1
if ($lastmem) { Add ("memory (last): " + (($lastmem -replace '^.*memory in brief:\s*', '') -replace '(.{0,260}).*', '$1')) }
Add "page faults/s (max): $pfmax"
$press = ($lines | Where-Object { $_ -match 'under pressure|memory pressure|Not enough memory|0x8007000E' }).Count
Add "memory pressure / out-of-memory lines: $press"
Add ""
# GPU work by shader / pass (Play-gpuprof.cmd: VICTORY_GPU_PASS_TIMES=1), newest lines
$gps = $lines | Where-Object { $_ -match 'gpuprof start:' } | Select-Object -First 1
$gpp = $lines | Where-Object { $_ -match 'gpuprof placement' } | Select-Object -Last 1
$gpt = $lines | Where-Object { $_ -match 'gpuprof top:' } | Select-Object -Last 1
if ($gps -or $gpt -or $gpp) {
    Add "GPU profile (gpuprof):"
    if ($gps) { Add ("  " + ($gps.Trim() -replace '^\S+Z\s+INFO\s+\S+:\s+', '')) }
    if ($gpp) { Add ("  " + ($gpp.Trim() -replace '^\S+Z\s+INFO\s+\S+:\s+', '' -replace ' ; ', "$([char]10)    ")) }
    if ($gpt) { Add ("  " + ($gpt.Trim() -replace '^\S+Z\s+INFO\s+\S+:\s+', '' -replace 'items=\[', "items:$([char]10)    " -replace ' ; ', "$([char]10)    " -replace '\]$', '')) }
    Add ""
}
# problems
$warn = $lines | Where-Object { $_ -match '\s(WARN|ERROR)\s' } | ForEach-Object { ($_ -replace '^\S+Z\s+', '') -replace '(\S+\s+\S+:\s+[^=:(]{0,70}).*', '$1' }
Add "warnings/errors by kind (top 12):"
$warn | Group-Object | Sort-Object Count -Descending | Select-Object -First 12 | ForEach-Object { Add ("  " + $_.Count + "x " + $_.Name) }
$exc = $lines | Where-Object { $_ -match 'exception|panicked|device removed|DXGI_ERROR' } | Select-Object -First 5
if ($exc) { Add "crash/exception lines:"; $exc | ForEach-Object { Add ("  " + $_.Trim().Substring(0, [math]::Min(220, $_.Trim().Length))) } }
$exit = Join-Path $RunDir "exit.txt"
if (Test-Path $exit) { Add ("exit: " + (Get-Content $exit -Raw).Trim()) } else { Add "exit: (no exit.txt - game still running or killed)" }
# menu actions (if logged)
$menu = $lines | Where-Object { $_ -match 'modmenu|mod menu' -and $_ -match 'changed|action|refused|failed' } | Select-Object -Last 8
if ($menu) { Add ""; Add "last menu actions:"; $menu | ForEach-Object { Add ("  " + (($_ -replace '^\S+Z\s+INFO\s+\S+:\s+', '').Substring(0, [math]::Min(200, $_.Length)))) } }

$report = Join-Path $RunDir "victory-report.txt"
$out | Set-Content -Encoding utf8 $report
$desk = [Environment]::GetFolderPath("Desktop")
Copy-Item $report (Join-Path $desk "victory-report.txt") -Force
Write-Host ($out -join "`n")
Write-Host ""
Write-Host "Saved: $report"
Write-Host "Copied to your Desktop: victory-report.txt  (send this file, plus victory.log if asked)"
