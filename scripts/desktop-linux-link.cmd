@echo off
"%LOCKER_ZIG%" clang --target=%LOCKER_LINUX_TARGET%-unknown-linux-gnu --ld-path="%LOCKER_LLD%" -B"%LOCKER_LINUX_LIBS%/" -L"%LOCKER_LINUX_LIBS%" %* -lc_nonshared
