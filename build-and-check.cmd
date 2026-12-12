@echo off
setlocal EnableDelayedExpansion
rem Take this folder once, before changing directory: %~dp0 can change afterwards.
set "HERE=%~dp0"
cd /d "%HERE%"
set "TOOLS="
set "FIX="
if exist "local-paths.cmd" call "local-paths.cmd"
set "DEST=crates\core\src\motec_capture\xcp\tuning\tests"
set "LOG=%HERE%build-log.txt"

echo unitune build started %DATE% %TIME% > "%LOG%"
echo Building unitune. This window closes itself when it finishes.
echo Progress is written to build-log.txt.

if defined FIX (
  echo == copy the two synthetic test files that are not in the repository >> "%LOG%"
  if not exist "%DEST%\SYNTHETIC-strict.m1cfg" copy /y "%FIX%\SYNTHETIC-strict.m1cfg" "%DEST%\" >> "%LOG%" 2>&1
  if not exist "%DEST%\SYNTHETIC-strict.m1pkg" copy /y "%FIX%\SYNTHETIC-strict.m1pkg" "%DEST%\" >> "%LOG%" 2>&1
)

set "BUILD=& '.\build.ps1'"
if defined TOOLS set "BUILD=& '.\build.ps1' -RustRoot '%TOOLS%\rust' -LlvmMingwRoot '%TOOLS%\llvm-mingw-20261020-msvcrt-x86_64' -CacheRoot '%TOOLS%\cargo-home'"

call :step "tool versions" "-Task Cargo -CargoArguments @('--version')"
if errorlevel 1 goto done
call :step "format check" "-Task Fmt"
if errorlevel 1 goto done
call :step "tests" "-Task Cargo -CargoArguments @('test','--workspace','--locked')"
if errorlevel 1 goto done
call :step "lint" "-Task Cargo -CargoArguments @('clippy','--workspace','--all-targets','--locked','--','-D','warnings')"
if errorlevel 1 goto done
call :step "release build" "-Task Cargo -CargoArguments @('build','--release','--locked','-p','ecuworkbench-app')"
if errorlevel 1 goto done

if not exist "target\release\unitune.exe" (
  echo RESULT: FAILED - build reported success but unitune.exe was not found >> "%LOG%"
  goto done
)

rem The portable folder: the program and everything it needs. Copy the whole
rem folder anywhere. Settings already in it are left alone.
echo. >> "%LOG%"
echo == portable folder >> "%LOG%"
if not exist "portable" mkdir "portable"
copy /y "target\release\unitune.exe" "portable\unitune.exe" >> "%LOG%" 2>&1
if errorlevel 1 ( echo RESULT: FAILED at portable folder - close unitune if it is open, then build again >> "%LOG%" & goto done )
xcopy /e /i /y /q "notices" "portable\notices" >> "%LOG%" 2>&1
copy /y "PORTABLE.txt" "portable\README.txt" >> "%LOG%" 2>&1
echo RESULT: ALL STEPS PASSED >> "%LOG%"

:done
echo Finished %DATE% %TIME% >> "%LOG%"
endlocal
exit /b 0

:step
echo. >> "%LOG%"
echo == %~1 >> "%LOG%"
powershell -NoProfile -ExecutionPolicy Bypass -Command "%BUILD% %~2" >> "%LOG%" 2>&1
if not errorlevel 1 exit /b 0
echo RESULT: FAILED at %~1 >> "%LOG%"
exit /b 1
