@echo off
rem Translates every shader of the title for victory-play.exe into cache-coolfox (a few minutes; no game window).
setlocal
rem CF_WORK: a folder for runs, caches and saves (default: the folder that holds this repository)
if not defined CF_WORK set "CF_WORK=%~dp0..\..\.."
set "W=%CF_WORK%"
for /f "delims==" %%v in ('set VICTORY_ 2^>nul') do set "%%v="
if not defined CF_GAME_DIR (echo Set CF_GAME_DIR to your own game dump folder ^(the one with game_scarlett_master.exe^). 1>&2 & exit /b 2)
set "VICTORY_GAME_DIR=%CF_GAME_DIR%"
set "VICTORY_CACHE_DIR=%W%\bvh-runs\cache-coolfox"
rem water transmission passes (console wave64) as two 32-lane waves: no white "snow" sea on NVIDIA (coolfox-play 00d46122)
set "VICTORY_WAVE_WIDE_ONLY=6871d6e4b3ac9a10,926c46bab3b86bd6,a10179ab7eda0dc3,369cbe906ea72764,2cc4c197ee29e291"
set "VICTORY_LOG=info"
if not defined CF_EXE set "CF_EXE=%~dp0..\..\target\release\victory.exe"
cd /d "%~dp0..\.."
"%CF_EXE%" shaders "%VICTORY_GAME_DIR%"
if /i "%~1"=="warm" "%CF_EXE%" warm --used
