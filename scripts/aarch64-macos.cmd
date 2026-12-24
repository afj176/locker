@echo off
"%LOCKER_ZIG%" cc -target aarch64-macos -Wno-unused-command-line-argument -L"%~dp0..\target\tools\darwin" %*
