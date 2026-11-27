@echo off
setlocal EnableExtensions
rem ===========================================================================
rem  VIctory AMD test launcher - RX 9070 XT (RDNA4), ray tracing ON
rem
rem    launch.cmd            ray tracing + FSR 4 Performance        (default)
rem    launch.cmd fg         + FSR 4 ML frame generation
rem    launch.cmd quality    FSR 4 Quality instead of Performance
rem    launch.cmd nort       ray tracing OFF (baseline to compare against)
rem    launch.cmd trace      diagnostics build + ray-tracing structure trace. For
rem                          measuring only: the driver builds its pipelines anew
rem                          for this .exe, so the picture is washed out / missing
rem                          passes until they are built (several runs).
rem    launch.cmd seriess    the game runs as a Series S: it sizes itself for about
rem                          7.6 GB instead of 13.5 (less RAM, VRAM and GPU work,
rem                          lower texture detail) - from VIctory-BigCheese
rem    launch.cmd bar        buffers the CPU fills live in card memory (Resizable BAR):
rem                          no RAM copy, no upload; up to 90%% of the VRAM budget
rem                          - from VIctory-BigCheese (needs Resizable BAR / SAM on)
rem    launch.cmd exact      the shader translator's AMD float shortcuts off (legacy
rem                          multiply, max/min, med3, fract) in compute programs (ray
rem                          tracing, light resolves, history): the console's exact
rem                          edge cases, slower - to test whether one of them is wrong
rem    launch.cmd trace dump diagnostics build; double-click dump-now.cmd during play to
rem                          write the ray-tracing data on the card to _victory-logs\dump
rem    launch.cmd probe      also record the game's exposure and light every frame
rem                          (_victory-logs\...-light.csv), to find what makes flares grow
rem    launch.cmd warm       build the driver pipeline cache from earlier runs, then exit
rem    launch.cmd trace warm the same for the diagnostics build (run before "trace")
rem  Options can be combined, e.g.  launch.cmd fg quality
rem
rem  Each run writes its own log + per-frame CSV to _victory-logs\ and adds a
rem  line to _victory-logs\test-runs.csv so several runs can be compared.
rem ===========================================================================
set "GAME_DIR=%~dp0"
if "%GAME_DIR:~-1%"=="\" set "GAME_DIR=%GAME_DIR:~0,-1%"
set "VIC=%GAME_DIR%\victory-amd\victory.exe"
set "LOGS=%GAME_DIR%\_victory-logs"
if not exist "%VIC%" ( echo [ERROR] Missing %VIC% & pause & exit /b 1 )
if not exist "%LOGS%" mkdir "%LOGS%"
cd /d "%LOGS%"

rem A newer build staged as victory.next.exe (copied while the old one was
rem running) is put in place now; the shader translator changed with it, so
rem the shaders are translated again once (about 2 minutes).
if exist "%GAME_DIR%\victory-amd\victory.next.exe" (
    move /y "%GAME_DIR%\victory-amd\victory.next.exe" "%VIC%" >nul || ( echo [ERROR] Could not replace victory.exe - is the game still running? & pause & exit /b 1 )
    echo Installed the new VIctory build. Translating shaders once, about 2 minutes...
    "%VIC%" shaders "%GAME_DIR%\shaders.rpf" "%GAME_DIR%\game_scarlett_master.exe" > "%LOGS%\precompile-shaders.log" 2>&1
    echo Shaders done.
)

rem Clear any VICTORY_* left in this console so every run starts identical.
for /f "delims==" %%v in ('set VICTORY_ 2^>nul') do set "%%v="

set "RT=1"
set "FG=0"
set "FSR=performance"
set "MODE=rt"
set "CONSOLE=series-x"
set "PROBE="
set "DUMP="
:args
if "%~1"=="" goto :argsdone
if /i "%~1"=="fg"      ( set "FG=1" & set "MODE=%MODE%+fg" )
if /i "%~1"=="quality" ( set "FSR=quality" & set "MODE=%MODE%+quality" )
if /i "%~1"=="nort"    ( set "RT=0" & set "MODE=nort%MODE:~2%" )
if /i "%~1"=="trace"   ( set "VIC=%GAME_DIR%\victory-amd\victory-diag.exe" & set "VICTORY_BVH_TRACE=1" & set "MODE=%MODE%+trace" )
if /i "%~1"=="seriess" ( set "CONSOLE=series-s" & set "MODE=%MODE%+seriess" )
if /i "%~1"=="bar"     ( set "VICTORY_WINDOWS_BAR_MB=6144" & set "VICTORY_WINDOW_CARD_PERCENT=90" & set "MODE=%MODE%+bar" )
if /i "%~1"=="probe"   ( set "PROBE=1" & set "MODE=%MODE%+probe" )
if /i "%~1"=="exact"   ( set "VICTORY_RDNA_FLOAT_COMPUTE=0" & set "MODE=%MODE%+exact" )
if /i "%~1"=="dump"    ( set "DUMP=1" & set "MODE=%MODE%+dump" )
if /i "%~1"=="warm"    goto :warm
shift
goto :args
:argsdone

rem ---- paths ---------------------------------------------------------------
set "VICTORY_GAME_DIR=%GAME_DIR%"
set "VICTORY_FIDELITYFX_DIR=%GAME_DIR%\fidelityfx-sdk"

rem ---- the fork's RDNA4 performance profile (same as INSTALL.bat writes) ---
set VICTORY_LOG=info
set VICTORY_TEXTURE_NO_WAIT=1
set VICTORY_RELAY=2
set VICTORY_WIDE_BACK=1
set VICTORY_CARD_REHASH_RUNS=1
set VICTORY_JOIN_COPIES=1
set VICTORY_INDIRECT_WINDOW=1
set VICTORY_RELAY_COPY=1
set VICTORY_CARD_STEPS=2
set VICTORY_INDIRECT_BATCH=2
set VICTORY_MAP_THREADS=1
set VICTORY_TITLE_PRIORITIES=0
set VICTORY_CARD_AWAKE=1
set VICTORY_SHOW_AFTER=1
set VICTORY_D3D12_DRED=light
set VICTORY_SKIP_PIPELINES=none
set VICTORY_THIN=1
set VICTORY_LATE_WAIT_LISTS=256
set VICTORY_JOIN_PARTS=8
set VICTORY_UPLOAD_AHEAD=1
set VICTORY_PORT_CONSTANTS=1
set VICTORY_PORT_ALL=1
set VICTORY_WINDOW_KB=512
set VICTORY_CARD_BUFFERS_MIN_MB=1
set VICTORY_PORT_GUARD=1
set VICTORY_PORT_JOURNAL=1
set VICTORY_FRAME_INTERVAL_MS=33.333
set VICTORY_FPS_CAP=30
set VICTORY_PIPELINE_WAIT_MS=50
set VICTORY_PC_CONTROLS=1

rem ---- 9070 XT specifics ---------------------------------------------------
rem Your driver (32.0.32029.2010) is the one whose shader compiler crashes on
rem some pipelines on RDNA4; keep the crash guard on (it is the default) so a
rem crash costs one pipeline instead of the run.
set VICTORY_COMPILER_GUARD=1
rem Record every pipeline the title creates so "launch.cmd warm" can pre-build
rem them into the driver cache between test runs (fewer hitches, and the ray
rem tracing builder's 52 pipelines are ready sooner).
set VICTORY_PIPELINE_BOOK=1
rem FSR 4 (ML) upscaling - Performance renders ~1080p for 4K output, which
rem buys back most of what ray tracing costs.
set "VICTORY_FSR_4K=%FSR%"
if "%FG%"=="1" set VICTORY_FIDELITYFX_FRAMEGEN=4

rem ---- ray tracing ---------------------------------------------------------
rem The title's own ray-traced indirect light (BVH builder). The ambient
rem stand-in below switches itself off while the builder runs, and covers the
rem run if the builder cannot start (e.g. a builder pipeline failed to compile).
set VICTORY_AMBIENT=0.8
set VICTORY_AMBIENT_REFLECT=1.5,0.35
if "%RT%"=="1" set VICTORY_BVH_BUILDER=1

rem ---- per-run log files ---------------------------------------------------
for /f %%t in ('powershell -NoProfile -Command "Get-Date -Format yyyyMMdd-HHmmss"') do set "STAMP=%%t"
set "RUN=test-%STAMP%-%MODE%"
set "VICTORY_FRAME_CSV=%LOGS%\%RUN%-frames.csv"
rem probe: the game's exposure and light, one line a frame (for flares that grow)
if "%PROBE%"=="1" set "VICTORY_LIGHT_PROBE=%LOGS%\%RUN%-light.csv"
rem dump (with trace): dump-now.cmd writes the ray-tracing data on the card to
rem _victory-logs\dump (about 2 GB; game-derived data, keep it out of the repo)
if "%DUMP%"=="1" (
    if not exist "%LOGS%\dump" mkdir "%LOGS%\dump"
    if exist "%LOGS%\dump\go" del "%LOGS%\dump\go"
    set "VICTORY_MEMORY_DUMP=%LOGS%\dump"
)

title VIctory test run: %MODE%
echo ===========================================================================
echo  VIctory AMD test run   mode: %MODE%   (FSR 4 %FSR%, ray tracing=%RT%, frame gen=%FG%, %CONSOLE%)
echo  Log:    _victory-logs\%RUN%.log
echo  Frames: _victory-logs\%RUN%-frames.csv
echo  In game: F3 = FPS/VRAM overlay, F5 = walk/drive keys, F6 = mouse lock.
echo  First start: press Enter (or A) once at the profile screen.
echo  Keep this window open; close the game to end the run.
echo ===========================================================================
"%VIC%" run "%GAME_DIR%\game_scarlett_master.exe" --console %CONSOLE% --execute > "%LOGS%\%RUN%.log" 2>&1
set "CODE=%ERRORLEVEL%"
echo.
powershell -NoProfile -ExecutionPolicy Bypass -File "%GAME_DIR%\victory-amd\launch-summary.ps1" -Log "%LOGS%\%RUN%.log" -Csv "%VICTORY_FRAME_CSV%" -Mode "%MODE%" -Code %CODE%
echo.
pause
exit /b %CODE%

:warm
rem --used: only the pipelines earlier runs drew with (thousands, not all 88,000
rem known); --again: also those listed done, since that list cannot tell
rem victory.exe and victory-diag.exe apart (the driver caches them apart).
echo Building the driver pipelines earlier runs used, for %VIC%
echo (several minutes, uses most CPU cores; Ctrl+C stops it)...
"%VIC%" warm --used --again
echo Done.
pause
exit /b 0
