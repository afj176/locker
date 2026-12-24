@echo off
setlocal
set "flags=%*"
"%LOCKER_ZIG%" cc -target aarch64-macos -Wno-unused-command-line-argument %flags:arm64-apple-macosx=aarch64-macos%
