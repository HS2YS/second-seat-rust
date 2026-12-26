@echo off
setlocal
cd /d "%~dp0src"
if not exist ..\dist mkdir ..\dist
for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "vs=%%i"
call "%vs%\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
cl /nologo /D_CRT_SECURE_NO_WARNINGS /W4 /EHsc /std:c++17 /O2 /MT /utf-8 /Fo%TEMP%\ /Fe..\dist\seatview.exe seatview.cpp seatsound.cpp windowsapp.lib ole32.lib avrt.lib user32.lib dxgi.lib d3d11.lib dxguid.lib winmm.lib advapi32.lib d3dcompiler.lib shlwapi.lib dwmapi.lib /link /SUBSYSTEM:WINDOWS /ENTRY:wmainCRTStartup || exit /b 1
set rdp=%~dp0freerdp
cl /nologo /LD /D_CRT_SECURE_NO_WARNINGS /W3 /wd4081 /EHsc /std:c++17 /O2 /MD /utf-8 /I"%rdp%\dist\include\freerdp3" /I"%rdp%\dist\include\winpr3" /I"%rdp%\ssl\include" /Fo%TEMP%\ /Fe..\dist\seatlink.dll seatlink.cpp /link /IMPLIB:%TEMP%\seatlink.lib /LIBPATH:"%rdp%\dist\lib" freerdp3.lib winpr3.lib freerdp-client3.lib winmm.lib || exit /b 1
copy /y "%rdp%\dist\bin\*3.dll" ..\dist >nul & copy /y "%rdp%\ssl\bin\lib*.dll" ..\dist >nul & copy /y "%rdp%\ssl\bin\zlib.dll" ..\dist >nul
cl /nologo /D_CRT_SECURE_NO_WARNINGS /EHsc /std:c++17 /O2 /MT /utf-8 /Fo%TEMP%\ /Fe..\dist\seateye.exe seateye.cpp user32.lib gdi32.lib dwmapi.lib winmm.lib /link /SUBSYSTEM:WINDOWS /ENTRY:mainCRTStartup || exit /b 1
set csc=%WINDIR%\Microsoft.NET\Framework64\v4.0.30319\csc.exe
%csc% /nologo /utf8output /codepage:65001 /platform:x64 /target:winexe /r:System.Web.Extensions.dll /r:System.ServiceProcess.dll /r:System.Security.dll /out:..\dist\Seat.exe SeatTray.cs SeatService.cs SeatLink.cs SeatInput.cs SeatDoor.cs SeatPause.cs Session.cs UsbDevice.cs || exit /b 1
