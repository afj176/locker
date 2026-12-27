@echo off
setlocal
set "cpu=%LOCKER_MAC_CPU%"
rem Apple's codesign adds a load command. Without room for it, it lands on the code.
"%LOCKER_ZIG%" cc -target %cpu%-macos.12.0 -Wno-unused-command-line-argument -Wl,-headerpad,0x100 -L"%~dp0..\target\tools\darwin" -L"%~dp0..\target\tools\desktop-apple" -F"%~dp0..\target\tools\desktop-apple" %*
