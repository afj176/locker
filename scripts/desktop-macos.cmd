@echo off
setlocal
set "cpu=%LOCKER_MAC_CPU%"
"%LOCKER_ZIG%" cc -target %cpu%-macos.12.0 -Wno-unused-command-line-argument -L"%~dp0..\target\tools\darwin" -L"%~dp0..\target\tools\desktop-apple" -F"%~dp0..\target\tools\desktop-apple" %*
