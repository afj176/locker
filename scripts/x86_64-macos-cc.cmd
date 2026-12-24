@echo off
setlocal
set "flags=%*"
"%LOCKER_ZIG%" cc -target x86_64-macos -Wno-unused-command-line-argument %flags:x86_64-apple-macosx=x86_64-macos%
