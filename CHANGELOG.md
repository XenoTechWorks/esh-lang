# Changelog

## Unreleased

**Toolchain**
- `esh build <folder>` and `esh run <folder>` build or run a project by path
- New build output: header with version, location, profile and timestamp;
  build time; `esh run` shows the launch command and exit status
- `esh` with no command shows a welcome guide
- `install.sh` adds `esh` to PATH for Bash, Zsh, Fish and POSIX shells

## v0.1.0 — first preview release

Experimental and pre-1.0: syntax and behaviour may change.

**Toolchain**
- `esh` command (Linux, macOS, Windows): `new`, `init`, `check`, `build`,
  `run`, `test`, `add`, `fetch`, `clean`, `emit-c`, `std`, `update`,
  `version`, `doctor`
- `esh.toml` projects, debug/release profiles, local path and git/GitHub
  dependencies pinned by `esh.lock`, stable/nightly update channels
- Stage-zero compiler (Python → C11 → native) with `--freestanding` object
  builds for kernels

**Language**
- Functions, inference, `if`/`while`/`for`/`match`, `break`/`continue`,
  constants, string interpolation
- Sized integers, `f32`/`f64`, fixed arrays, checked and wrapping
  arithmetic, bit operations, `packed struct`
- Structs with methods, `static`/`mut`/`priv`, interfaces with dynamic
  dispatch
- Generic functions and structs with inference and bounds (monomorphized)
- Memory without a garbage collector: `List`, `Box`, owning structs, `move`,
  borrows, `drop()` destructors; `Ptr`, `alloc`, `free` inside `unsafe`
- Java-style packages; `extern`/`export`, `asm`, volatile access

**Standard library**
- `std.math`, `std.text`, `std.mem`, `std.bits`, `std.io`, `std.fs`,
  `std.process`, `std.collections` (Stack, Queue, HashMap), `std.ui`
  (immediate-mode GUI), `std.ui.window` (SDL2), `std.ui.image`
