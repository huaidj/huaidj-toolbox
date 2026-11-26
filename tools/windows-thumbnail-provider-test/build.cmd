@echo off
rem Build the Windows Explorer thumbnail-provider test probe for the current checkout.
rem
rem Usage: build.cmd [BUILD_DIR] [VCVARS_BAT]
rem
rem   BUILD_DIR    Optional output directory for the compiled probe (created
rem                when missing). Default:
rem                %LOCALAPPDATA%\HuaiDJ\BuildCache\WindowsThumbnailProviderTest\<key>
rem                where <key> is a SHA-256 prefix of the checkout path, so
rem                different checkouts never share a build cache.
rem   VCVARS_BAT   Optional full path to a Visual Studio vcvars64.bat. When
rem                omitted, an already initialized x64 developer environment is
rem                reused; otherwise vswhere locates the newest installed
rem                Visual C++ toolchain. No machine-specific path is built in.
rem
rem Environment overrides:
rem   MIXTAPE_PROVIDER_BUILD    same as BUILD_DIR (the argument wins)
rem   MIXTAPE_VCVARS            same as VCVARS_BAT (the argument wins)
rem   MIXTAPE_PROVIDER_TEMP     compiler temporary directory (default: keep the
rem                             caller's TEMP/TMP unchanged)
rem
rem Exit code 3 means a prerequisite is missing (checkout key, writable build
rem directory, or Visual C++ toolchain). Compiler failures propagate cl.exe's
rem own exit code.

setlocal
set "MIXTAPE_PROVIDER_CHECKOUT=%~dp0..\.."
for /f %%K in ('powershell -NoProfile -Command "$taskPath=[IO.Path]::GetFullPath($env:MIXTAPE_PROVIDER_CHECKOUT).TrimEnd('\').ToLowerInvariant(); $taskSha=[Security.Cryptography.SHA256]::Create(); [BitConverter]::ToString($taskSha.ComputeHash([Text.Encoding]::UTF8.GetBytes($taskPath))).Replace('-','').Substring(0,20).ToLowerInvariant()"') do set "MIXTAPE_PROVIDER_KEY=%%K"
if not defined MIXTAPE_PROVIDER_KEY exit /b 3

if not "%~1"=="" set "MIXTAPE_PROVIDER_BUILD=%~1"
if not defined MIXTAPE_PROVIDER_BUILD set "MIXTAPE_PROVIDER_BUILD=%LOCALAPPDATA%\HuaiDJ\BuildCache\WindowsThumbnailProviderTest\%MIXTAPE_PROVIDER_KEY%"
if not exist "%MIXTAPE_PROVIDER_BUILD%" mkdir "%MIXTAPE_PROVIDER_BUILD%" 2>nul
if not exist "%MIXTAPE_PROVIDER_BUILD%" echo [windows-thumbnail-provider-test] cannot create build directory "%MIXTAPE_PROVIDER_BUILD%": pass a writable directory as the first argument or set MIXTAPE_PROVIDER_BUILD 1>&2
if not exist "%MIXTAPE_PROVIDER_BUILD%" exit /b 3

if defined MIXTAPE_PROVIDER_TEMP if not exist "%MIXTAPE_PROVIDER_TEMP%" mkdir "%MIXTAPE_PROVIDER_TEMP%" 2>nul
if defined MIXTAPE_PROVIDER_TEMP if not exist "%MIXTAPE_PROVIDER_TEMP%" exit /b 3
if defined MIXTAPE_PROVIDER_TEMP set "TEMP=%MIXTAPE_PROVIDER_TEMP%"
if defined MIXTAPE_PROVIDER_TEMP set "TMP=%MIXTAPE_PROVIDER_TEMP%"

if not "%~2"=="" set "MIXTAPE_VCVARS=%~2"
if not defined MIXTAPE_VCVARS if not defined VSCMD_ARG_TGT_ARCH set "MIXTAPE_VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
if not defined MIXTAPE_VCVARS if not defined VSCMD_ARG_TGT_ARCH if exist "%MIXTAPE_VSWHERE%" for /f "delims=" %%V in ('"%MIXTAPE_VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath') do set "MIXTAPE_VS_INSTALL=%%V"
if not defined MIXTAPE_VCVARS if not defined VSCMD_ARG_TGT_ARCH if defined MIXTAPE_VS_INSTALL set "MIXTAPE_VCVARS=%MIXTAPE_VS_INSTALL%\VC\Auxiliary\Build\vcvars64.bat"
ver >nul
if defined MIXTAPE_VCVARS call "%MIXTAPE_VCVARS%"
if errorlevel 1 exit /b %errorlevel%
where cl.exe >nul 2>nul
if errorlevel 1 echo [windows-thumbnail-provider-test] cl.exe not found: run an x64 developer prompt, pass vcvars64.bat as the second argument, or set MIXTAPE_VCVARS 1>&2
if errorlevel 1 exit /b 3

echo [windows-thumbnail-provider-test] build directory: "%MIXTAPE_PROVIDER_BUILD%"
cl /nologo /std:c++17 /EHsc /W4 /MT /O2 /Fe"%MIXTAPE_PROVIDER_BUILD%\MixtapeProviderProbe.exe" /Fo"%MIXTAPE_PROVIDER_BUILD%\probe.obj" /Fd"%MIXTAPE_PROVIDER_BUILD%\probe.pdb" "%~dp0probe.cpp" shell32.lib shlwapi.lib ole32.lib user32.lib gdi32.lib propsys.lib uuid.lib
exit /b %errorlevel%
