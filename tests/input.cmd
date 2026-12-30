@echo off
setlocal
cd /d "%~dp0.." || exit /b 1
cargo test -p seat-core --test input_tests
set "result=%errorlevel%"
exit /b %result%
