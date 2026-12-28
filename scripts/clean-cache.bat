@echo off
setlocal
rem ============================================================
rem Clean the Rust build cache (target\).
rem
rem Usage:
rem   scripts\clean-cache.bat           light clean (next build stays fast)
rem   scripts\clean-cache.bat --all     delete the whole target\ folder
rem   scripts\clean-cache.bat --help    show usage
rem
rem Light clean removes:
rem   target\debug, target\release      cache of plain "cargo" runs; the
rem                                     other scripts use target\windows
rem   target\windows\debug\incremental  rebuilt on demand
rem   target\windows\debug\examples     rebuilt on demand
rem It keeps target\windows\debug\deps, so glaux-app.bat does not have to
rem compile the external crates again.
rem
rem Close Glaux and stop running cargo builds first: files may be locked.
rem Keep this file ASCII-only (see glaux-mcp.bat).
rem ============================================================

set "MODE=light"
if "%~1"=="" goto args_ok
if /i "%~1"=="--help" goto usage
if /i "%~1"=="-h" goto usage
if /i not "%~1"=="--all" goto bad_args
if not "%~2"=="" goto bad_args
set "MODE=all"
:args_ok

for %%I in ("%~dp0..") do set "ROOT=%%~fI"
set "TARGET=%ROOT%\target"

if not exist "%ROOT%\Cargo.toml" (
    echo Cargo.toml not found next to scripts\. Nothing was deleted. 1>&2
    exit /b 1
)
if not exist "%TARGET%\" (
    echo target\ does not exist. Nothing to clean.
    exit /b 0
)

rem A program running from target\ locks its own exe. Stop before deleting
rem anything. An installed Glaux outside target\ does not matter.
powershell -NoProfile -Command "$t = $env:TARGET + '\'; $p = @(Get-Process | Where-Object { $_.Path -and $_.Path.StartsWith($t, [StringComparison]::OrdinalIgnoreCase) }); foreach ($x in $p) { '  {0}.exe (PID {1})' -f $x.Name, $x.Id }; if ($p.Count) { exit 1 }"
if errorlevel 1 (
    echo The programs above are running from target\. 1>&2
    echo Close them ^(glaux-app.exe / glaux-mcp.exe^) and run this again. Nothing was deleted. 1>&2
    exit /b 1
)

set "FAILED="
call :show_size Before
if "%MODE%"=="all" (
    call :remove "target"
) else (
    call :remove "target\debug"
    call :remove "target\release"
    call :remove "target\windows\debug\incremental"
    call :remove "target\windows\debug\examples"
)
call :show_size After

if defined FAILED (
    echo Some files could not be deleted. Close Glaux, stop cargo and rust-analyzer, then run this again. 1>&2
    exit /b 1
)
exit /b 0

rem ---- subroutines ----

rem rd returns 0 even when files are locked, so check the folder itself.
:remove
if not exist "%ROOT%\%~1\" exit /b 0
echo Deleting %~1 ...
rd /s /q "%ROOT%\%~1"
if exist "%ROOT%\%~1\" set "FAILED=1"
exit /b 0

rem Sum of file sizes. Hard links are counted once per name, so the disk
rem space really freed can be a little smaller.
:show_size
powershell -NoProfile -Command "$s = 0; if (Test-Path -LiteralPath $env:TARGET) { $s = (Get-ChildItem -LiteralPath $env:TARGET -Recurse -File -Force -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum }; '{0,-6} target\ = {1:N2} GB' -f '%~1', ($s / 1GB)"
exit /b 0

:bad_args
echo Unknown arguments: %* 1>&2
call :print_usage 1>&2
exit /b 1

:usage
call :print_usage
exit /b 0

:print_usage
echo usage: clean-cache.bat [--all ^| --help]
echo.
echo   (no argument)  Light clean. Deletes target\debug, target\release,
echo                  target\windows\debug\incremental and
echo                  target\windows\debug\examples. Keeps the compiled
echo                  crates of glaux-app.bat, so its next build stays fast.
echo   --all          Deletes the whole target\ folder. The next build
echo                  compiles everything again.
echo   -h, --help     Shows this help.
echo.
echo Close Glaux and stop running cargo builds before cleaning.
exit /b 0
