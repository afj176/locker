@echo off
setlocal
set "flags=%*"
"%LOCKER_ZIG%" cc -target aarch64-linux-musl %flags:aarch64-unknown-linux-musl"=aarch64-linux-musl"%
