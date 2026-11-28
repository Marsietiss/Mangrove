# Unattended single-flip run: Run-cf-auto.cmd with capture2 exe, present-only captures every 100 frames 2000..10000,
# W held 200-900 s, stopped at frame 10000 / 11 min / C: < 20.5 GB. Args: -Name <run name> -Sets <"NAME=value",...>
param([string]$Name, [string[]]$Sets = @(), [string]$Frames = '', [int]$StopAt = 10000, [string]$Kbm = '200:W*700', [string]$Exe = '')
$W = if ($env:CF_WORK) { $env:CF_WORK } else { (Resolve-Path "$PSScriptRoot\..\..\..").Path }
Get-ChildItem Env: | Where-Object { $_.Name -like 'AUTO_*' } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
if ($Exe) { $env:AUTO_EXE = $Exe }
if ($Kbm) { $env:AUTO_KBM = $Kbm }
$env:AUTO_FRAMES = if ($Frames) { $Frames } else {
  # every 50 frames 2000-10000, plus back-to-back pairs in the water shots (flicker)
  $list = (40..200) | ForEach-Object { $_ * 50 }
  $pairs = @(4800,4801,5100,5101,7200,7201,7800,7801,8400,8401)
  (($list + $pairs) | Sort-Object -Unique) -join ','
}
for ($i = 0; $i -lt $Sets.Count; $i++) { Set-Item "Env:AUTO_SET$($i+1)" $Sets[$i] }
$p = Start-Process cmd -ArgumentList "/c `"$PSScriptRoot\Run-cf-auto.cmd`" $Name" -PassThru -WindowStyle Hidden
Start-Sleep 15
$run = (Get-Content "$W\last-auto-run.txt").Trim()
$t0 = Get-Date
while ((New-TimeSpan $t0 (Get-Date)).TotalSeconds -lt 660) {
  if (Test-Path "$run\frames\frame-$StopAt.png") { Start-Sleep 2; break }
  if (-not (Get-Process | Where-Object { $_.ProcessName -like 'victory*' })) { break }
  if ((Get-PSDrive C).Free/1GB -lt 20.5) { "low disk"; break }
  Start-Sleep 5
}
Get-Process | Where-Object { $_.ProcessName -like 'victory*' } | Stop-Process -Force
$p.WaitForExit(30000) | Out-Null
"done $(Get-Date -Format HH:mm:ss) $run"
