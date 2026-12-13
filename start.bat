@echo off
rem Double-click this file to build and start BootScope.
title BootScope
cd /d "%~dp0"

rem QEMU's usual install folder, in case it is not on PATH.
set "PATH=%PATH%;C:\Program Files\qemu"

where cargo >nul 2>nul
if errorlevel 1 (
  echo Rust is not installed. Install it from https://rustup.rs and run this file again.
  pause
  exit /b 1
)
where qemu-system-x86_64 >nul 2>nul
if errorlevel 1 (
  echo QEMU is not installed. Install it from https://qemu.weilnetz.de/w64/ and run this file again.
  pause
  exit /b 1
)

where git >nul 2>nul
if not errorlevel 1 (
  echo Getting the newest version...
  git pull --ff-only
)

echo.
echo Building BootScope. The first time this takes a few minutes...
echo A QEMU window with the BootScope desktop will open. Click inside it to use it.
echo.
cargo run
if errorlevel 1 pause
