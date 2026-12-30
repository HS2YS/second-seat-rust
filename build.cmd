@echo off
setlocal
cd /d "%~dp0" || exit /b 1
set "rdp=%~dp0freerdp"
if not exist "%rdp%\dist\lib\freerdp3.lib" (
    echo FreeRDP build not found in freerdp\dist. Run build-freerdp.cmd first.
    exit /b 1
)
if not defined FREERDP_DIST set "FREERDP_DIST=%rdp%\dist"
cargo build --release -p seat -p seatview -p seateye -p seat-setup || exit /b 1
if exist dist rmdir /s /q dist
mkdir dist || exit /b 1
copy /y target\release\Seat.exe dist\ >nul || exit /b 1
copy /y target\release\seatview.exe dist\ >nul || exit /b 1
copy /y target\release\seateye.exe dist\ >nul || exit /b 1
copy /y target\release\Setup.exe dist\ >nul || exit /b 1
copy /y "%rdp%\dist\bin\*.dll" dist\ >nul || exit /b 1
copy /y "%rdp%\ssl\bin\*.dll" dist\ >nul || exit /b 1
copy /y THIRD-PARTY.txt dist\ >nul || exit /b 1
cargo build --release -p seat-setup --features embed-dist || exit /b 1
copy /y target\release\Setup.exe SecondSeatSetup.exe >nul || exit /b 1
echo BUILT
