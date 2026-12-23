@echo off
rem ESH toolchain launcher (Windows cmd). Builds esh.exe with cargo when missing.
set "ESH_ROOT=%~dp0.."
if not exist "%ESH_ROOT%\target\release\esh.exe" (
    where cargo >nul 2>nul || (echo esh: Rust's cargo is required to build the toolchain ^(https://rustup.rs^) 1>&2 & exit /b 1)
    echo esh: building the toolchain ^(one time after install^)... 1>&2
    cargo build --release --quiet --manifest-path "%ESH_ROOT%\Cargo.toml" 1>&2 || exit /b 1
)
"%ESH_ROOT%\target\release\esh.exe" %*
exit /b %errorlevel%
