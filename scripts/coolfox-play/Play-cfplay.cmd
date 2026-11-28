@echo off
rem cool_fox f4b48ad7 + eye fix (guarded) + controls + XCL code removed + wave64 fallback + BVH builder fixes (AVZ #66, #142) + AVZ #82 shadows. Branch coolfox-play.
rem Arguments: 1st = s or x (console), 2nd = rt (ray-traced lighting via the structure builder) or - , 3rd = 30 (capped at the title's 30 fps; default uncapped 60).
rem cool_fox's own launcher settings (pareto-residency). Argument: x = Series X (default Series S, as cool_fox).
setlocal
rem CF_WORK: a folder for runs, caches and saves (default: the folder that holds this repository)
if not defined CF_WORK set "CF_WORK=%~dp0..\..\.."
set "W=%CF_WORK%"
for /f "delims==" %%v in ('set VICTORY_ 2^>nul') do set "%%v="
for /f %%t in ('powershell -NoProfile -Command "Get-Date -Format yyyyMMdd-HHmmss"') do set "TS=%%t"
set "CONSOLE=series-s"
if /i "%~1"=="x" set "CONSOLE=series-x"
set "RUN=%W%\bvh-runs\%TS%-cfplay-%CONSOLE%-play"
mkdir "%RUN%"
rem the mod menu (F8: live switches, stats) and the control port for agents (127.0.0.1:47800, tools\victory-mcp);
rem title memory writes (clock, time scale, write_memory) stay off: VICTORY_CONTROL_WRITE=1 turns them on
set "VICTORY_MOD_MENU=1"
set "VICTORY_CONTROL=1"
set "VICTORY_RUN_DIR=%RUN%"
if not defined CF_GAME_DIR (echo Set CF_GAME_DIR to your own game dump folder ^(the one with game_scarlett_master.exe^). 1>&2 & exit /b 2)
set "VICTORY_GAME_DIR=%CF_GAME_DIR%"
set "VICTORY_DATA_DIR=%W%\bvh-runs\data-9376"
robocopy "%VICTORY_DATA_DIR%\7952987A\saves" "%W%\bvh-runs\data-9376-backup\%TS%" /e /njh /njs /nfl /ndl >nul
set "VICTORY_CACHE_DIR=%W%\bvh-runs\cache-coolfox"
rem water transmission passes (console wave64) as two 32-lane waves: no white "snow" sea on NVIDIA (coolfox-play 00d46122)
set "VICTORY_WAVE_WIDE_ONLY=6871d6e4b3ac9a10,926c46bab3b86bd6,a10179ab7eda0dc3,369cbe906ea72764,2cc4c197ee29e291"
rem the title keeps seeing itself as the active window
set "VICTORY_KEEP_ACTIVE=1"
rem mem10: placed views keyed without padding/unused words (Vice-Tay #27, run TAY1)
set "VICTORY_PLACED_PADDING=1"
rem mem10: a title write that trips a guard makes the textures there due next frame (ground flicker)
set "VICTORY_GUARD_TELLS_TEXTURES=1"
rem mem10: at most 32 lists in the air before a settle, so GPU results land at most ~1/3 frame late (stretched skinned meshes)
set "VICTORY_LATE_WAIT_LISTS=32"
rem run NX1 set (clean, 23.7 fps heavy vs 20.0 capped/off): uncapped 60 + perf switches; 3rd arg 30 = capped
set "VICTORY_FRAME_UNCAP=1"
if "%~3"=="30" set "VICTORY_FRAME_UNCAP="
set "VICTORY_GUARD_OUTSIDE=1"
set "VICTORY_CARD_CHANGED_LIST=1"
set "VICTORY_CACHE_CORES=1"
set "VICTORY_ABSENT_ONCE=1"
set "VICTORY_SETTLE_ROOM=1"
set "VICTORY_CHECKS_BEFORE_HOST=1"
set "VICTORY_ASK_EARLY=2"
set "VICTORY_BURY_LAG=16"
set "VICTORY_TITLE_PRIORITIES=0"
rem run MEM4 (clean vs NX1, 24.0 fps / 44.0 ms heavy): far-tree tint fix + library save off-play + Series S target room
set "VICTORY_AMBIENT_HUE=1"
set "VICTORY_LIBRARY_STORE_LATER=1"
set "VICTORY_LIBRARY_SAVE_S=300"
set "VICTORY_TARGETS_ROOM_SETTLED=1"
set "VICTORY_TARGET_PRIORITY=1"
set "VICTORY_LOG=warn,victory_gpu::host=info,victory_gpu::pipeline=info"
rem cool_fox's Play-VIctory.cmd pareto-residency settings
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
rem ours: no glowing eyes (ray-traced reflections cleared while the structure builder is off)
set "VICTORY_REFLECTION=miss"
rem relay race guard (AVZ #138: RELAY=2 + CARD_STEPS=2 without it lands stale pieces)
set "VICTORY_FETCH_CHECK=1"
rem pipelines this run makes are written down, for "victory warm --used" before later runs
set "VICTORY_PIPELINE_BOOK=1"
if /i "%~2"=="rt" set "VICTORY_BVH_BUILDER=1"
if /i "%~2"=="rt" set "VICTORY_REFLECTION="
if not defined CF_EXE set "CF_EXE=%~dp0..\..\target\release\victory.exe"
set "EXE=%CF_EXE%"
set > "%RUN%\env.txt"
cd /d "%~dp0..\.."
"%EXE%" run "%VICTORY_GAME_DIR%\game_scarlett_master.exe" --execute --console %CONSOLE% > "%RUN%\victory.log" 2>&1
echo exit %ERRORLEVEL% > "%RUN%\exit.txt"
