@echo off
rem make the pipelines earlier runs drew with (warm --used; it translates their shaders into cache-coolfox as it goes).
rem 1st argument "all": first translate every shader of the title (Shaders-cfplay's first step; ~0.7 GB more on C:).
rem CPU and driver only, no game window. Log: play-coolfox\warm-mangrove.log
setlocal
set "W=%~dp0.."
for /f "delims==" %%v in ('set VICTORY_ 2^>nul') do set "%%v="
set "VICTORY_GAME_DIR=%W%\game"
set "VICTORY_CACHE_DIR=%W%\bvh-runs\cache-mod8"
set "VICTORY_WAVE_WIDE_ONLY=6871d6e4b3ac9a10,926c46bab3b86bd6,a10179ab7eda0dc3,369cbe906ea72764,2cc4c197ee29e291"
set "VICTORY_WATER_SCATTER=title"
set "VICTORY_LOG=info"
rem a fresh byte copy of the exe
copy /b /y "%~dp0victory.exe" "%~dp0victory-mangrove-warm.exe" >nul
cd /d "%W%\victory-coolfox"
if /i "%~1"=="all" echo shaders start %DATE% %TIME% >> "%~dp0warm-mangrove.log"
if /i "%~1"=="all" "%~dp0victory-mangrove-warm.exe" shaders "%VICTORY_GAME_DIR%" >> "%~dp0warm-mangrove.log" 2>&1
if /i "%~1"=="all" echo shaders exit %ERRORLEVEL% %DATE% %TIME% >> "%~dp0warm-mangrove.log"
echo warm start %DATE% %TIME% >> "%~dp0warm-mangrove.log"
"%~dp0victory-mangrove-warm.exe" warm --used >> "%~dp0warm-mangrove.log" 2>&1
echo warm exit %ERRORLEVEL% %DATE% %TIME% >> "%~dp0warm-mangrove.log"
