@echo off
rem SPDX-License-Identifier: LGPL-2.1-or-later
title DisplayCaps screen test
cd /d "%~dp0"
echo.
echo   DisplayCaps screen test. It only looks; it changes nothing on your PC.
echo   You can skip any step by answering N, and close this window at any time.
powershell -NoProfile -ExecutionPolicy Bypass -File "files\test.ps1" %*
echo.
if not "%1"=="-Auto" pause
