@echo off
rem Unattended coolfox-play run: diagnostics exe (victory-play-capture.exe), cool_fox's pareto-residency settings
rem (as Play-cfplay.cmd s), the pre-boat save copied into its own data folder (the user's saves are never touched),
rem scripted keys, frame captures. %1 = run name.
rem AUTO_FRAMES (capture list), AUTO_KBM (VICTORY_KBM script), AUTO_EXE, AUTO_CONSOLE (series-s|series-x),
rem AUTO_SET1..AUTO_SET6 ("NAME=value", applied last: bisect overrides).
setlocal
rem CF_WORK: a folder for runs, caches and saves (default: the folder that holds this repository)
if not defined CF_WORK set "CF_WORK=%~dp0..\..\.."
set "W=%CF_WORK%"
for /f "delims==" %%v in ('set VICTORY_ 2^>nul') do set "%%v="
for /f %%t in ('powershell -NoProfile -Command "Get-Date -Format yyyyMMdd-HHmmss"') do set "TS=%%t"
set "RUN=%W%\bvh-runs\%TS%-cfauto-%~1"
mkdir "%RUN%\frames"
set "VICTORY_DATA_DIR=%W%\bvh-runs\data-auto"
if exist "%VICTORY_DATA_DIR%" rmdir /s /q "%VICTORY_DATA_DIR%"
mkdir "%VICTORY_DATA_DIR%\7952987A"
robocopy "%W%\bvh-runs\saves-preboat" "%VICTORY_DATA_DIR%\7952987A" /e /njh /njs /nfl /ndl >nul
if not defined CF_GAME_DIR (echo Set CF_GAME_DIR to your own game dump folder ^(the one with game_scarlett_master.exe^). 1>&2 & exit /b 2)
set "VICTORY_GAME_DIR=%CF_GAME_DIR%"
set "VICTORY_CACHE_DIR=%W%\bvh-runs\cache-coolfox"
set "VICTORY_LOG=warn,victory_gpu::host=info,victory_gpu::pipeline=info,victory_gpu::queue=info"
set "VICTORY_AMBIENT_AIR=1.5"
rem TEXTURE_NO_WAIT=0 (rainbow fix) reverted 15:50: run S with it had broken water and sky; retest alone later
set "VICTORY_TEXTURE_NO_WAIT=1"
set "VICTORY_RELAY=2"
set "VICTORY_WIDE_BACK=1"
set "VICTORY_CARD_REHASH_RUNS=1"
set "VICTORY_JOIN_COPIES=1"
set "VICTORY_INDIRECT_WINDOW=1"
set "VICTORY_RELAY_COPY=1"
set "VICTORY_CARD_STEPS=2"
set "VICTORY_INDIRECT_BATCH=2"
set "VICTORY_MAP_THREADS=1"
set "VICTORY_CARD_AWAKE=1"
set "VICTORY_SHOW_AFTER=1"
set "VICTORY_AMBIENT=0.8"
set "VICTORY_THIN=1"
set "VICTORY_JOIN_PARTS=8"
set "VICTORY_UPLOAD_AHEAD=1"
set "VICTORY_LEVELS_ON_DEMAND=1"
set "VICTORY_CARD_BUFFERS_MIN_KB=64"
set "VICTORY_REFLECTION=miss"
set "VICTORY_FETCH_CHECK=1"
if not defined AUTO_NOKEYS set "VICTORY_KEYS=30:Enter,35:Enter,50:Right,50.65:Enter,65:Enter,90:Enter,120:Enter"
if defined AUTO_KBM set "VICTORY_KBM=%AUTO_KBM%"
set "VICTORY_CAPTURE=%RUN%\frames"
if not defined AUTO_FRAMES set "AUTO_FRAMES=900,1200,1500,1800,2100,2400,2700,3000,3300,3600,3900,4200,4500,4800,5100,5400,5700,6000,6300,6600,6900,7200"
set "VICTORY_CAPTURE_FRAMES=%AUTO_FRAMES%"
set "CONSOLE=series-s"
if defined AUTO_CONSOLE set "CONSOLE=%AUTO_CONSOLE%"
if not defined CF_EXE set "CF_EXE=%~dp0..\..\target\release\victory.exe"
set "EXE=%CF_EXE%"
if defined AUTO_EXE set "EXE=%AUTO_EXE%"
if defined AUTO_SET1 set "%AUTO_SET1%"
if defined AUTO_SET2 set "%AUTO_SET2%"
if defined AUTO_SET3 set "%AUTO_SET3%"
if defined AUTO_SET4 set "%AUTO_SET4%"
if defined AUTO_SET5 set "%AUTO_SET5%"
if defined AUTO_SET6 set "%AUTO_SET6%"
rem an AUTO_SETn may name the console too (AUTO_CONSOLE=series-x)
if defined AUTO_CONSOLE set "CONSOLE=%AUTO_CONSOLE%"
set > "%RUN%\env.txt"
echo %EXE% %CONSOLE% cache=%VICTORY_CACHE_DIR% > "%RUN%\run-info.txt"
echo %RUN%> "%W%\last-auto-run.txt"
cd /d "%~dp0..\.."
"%EXE%" run "%VICTORY_GAME_DIR%\game_scarlett_master.exe" --execute --console %CONSOLE% > "%RUN%\victory.log" 2>&1
echo exit %ERRORLEVEL% > "%RUN%\exit.txt"
