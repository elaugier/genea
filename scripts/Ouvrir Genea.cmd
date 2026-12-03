@echo off
setlocal
pushd "%~dp0" || exit /b 1
".\genea.exe" launch
set "GENEA_EXIT_CODE=%ERRORLEVEL%"
popd
if not "%GENEA_EXIT_CODE%"=="0" pause
exit /b %GENEA_EXIT_CODE%
