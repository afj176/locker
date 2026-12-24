@echo off
"%LOCKER_ZIG%" cc -target x86_64-macos -Wno-unused-command-line-argument -L"%~dp0..\target\tools\darwin" %*
