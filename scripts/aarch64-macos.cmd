@echo off
rem Apple's codesign adds a load command. Without room for it, it lands on the code.
"%LOCKER_ZIG%" cc -target aarch64-macos -Wno-unused-command-line-argument -Wl,-headerpad,0x100 -L"%~dp0..\target\tools\darwin" %*
