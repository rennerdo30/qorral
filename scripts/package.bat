@echo off
rem Build Qorral Windows setup + portable zip into artifacts\installer.
rem Build only: never installs Qorral and never touches PATH.
rem Usage: scripts\package.bat [-FetchNsis]
setlocal
cd /d "%~dp0.."
call "%~dp0_setup.bat" || exit /b 1
pwsh -NoProfile -ExecutionPolicy Bypass -File "%~dp0package.ps1" %*
exit /b %errorlevel%
