@echo off
setlocal
set "flags=%*"
"%LOCKER_ZIG%" cc -target x86_64-linux-musl %flags:x86_64-unknown-linux-musl"=x86_64-linux-musl"%
