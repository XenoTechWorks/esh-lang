# The `esh` command

`esh` is the ʃ# toolchain manager and build tool, in the spirit of Cargo. It
runs on Linux, macOS, and Windows.

**Requirements:** Python 3.10+, a C compiler (GCC or Clang; on Windows,
LLVM/Clang or MinGW-w64 GCC; MSVC is not supported), and git for updates.
SDL2 is only needed for `std.ui.window`.

## Install

```sh
# Linux / macOS, from a checkout of this repository
./install.sh                    # links ~/.esh/bin/esh to this checkout
export PATH="$HOME/.esh/bin:$PATH"

# Windows (PowerShell), from a checkout
.\install.ps1                   # adds <checkout>\bin to your user PATH
```

Set `ESH_REPO=<git url>` (and optionally `ESH_CHANNEL=stable|nightly`) to
clone a fresh toolchain into `~/.esh/toolchain` instead. Run `esh doctor` to
confirm everything is in place.

## Commands

| Command | What it does |
|---|---|
| `esh new <name> [--bin\|--lib\|--gui\|--kernel]` | Create a project from a template |
| `esh init [name]` | Create a project in the current directory |
| `esh check [files...]` | Type-check the project (or files) without building |
| `esh build [--release] [file.esh]` | Build into `target/debug` or `target/release` |
| `esh run [--release] [file.esh] [-- args]` | Build and run |
| `esh test [filter]` | Build and run `tests/*.esh`; compare stdout with `tests/<name>.out` |
| `esh clean` | Remove `target/` |
| `esh emit-c [file.esh]` | Print the generated C |
| `esh std` | List standard library packages |
| `esh update [--channel stable\|nightly] [--check]` | Update the compiler and std library |
| `esh version [-v]` / `esh --version` | Toolchain version and channel |
| `esh doctor` | Check Python, C compiler, git, and SDL2 |

Commands work from any directory inside a project; `esh` searches upward for
`esh.toml`. Single files work without a project: `esh run script.esh`.

## Projects

```
hello/
├── esh.toml
├── src/
│   └── main.esh
└── tests/
    ├── smoke.esh
    └── smoke.out      # optional expected stdout
```

```toml
[package]
name = "hello"
version = "0.1.0"
kind = "bin"            # "bin" or "lib"
entry = "src/main.esh"

[build]
freestanding = false    # true: no libc, builds target/<profile>/<name>.o
cflags = []             # extra C compiler flags, e.g. ["-mno-red-zone"]
links = []              # extra libraries, e.g. ["m"]
paths = []              # extra package roots inside the project

[dependencies]
shapes = "../shapes"    # local path dependencies (a registry comes later)
```

- `src/` is the package root: package `geometry.shapes` lives in
  `src/geometry/shapes/`.
- A **lib** project has no `main`; `esh build` and `esh check` type-check
  every file in `src/`. Other projects use it through `[dependencies]`.
- **Profiles:** debug builds use `-O0 -g`; `--release` uses `-O2`.
- Libraries requested by packages with `link "SDL2"` are linked
  automatically.

## Updating

The compiler and standard library ship together, so `esh update` updates
both. It requires the toolchain to be a git checkout (the install scripts set
this up) without local changes.

- **nightly** follows the `nightly` branch.
- **stable** checks out the newest `v*` release tag.

`esh update --check` reports whether an update exists without changing
anything.

## Not yet

A package registry, `esh fmt`, `esh doc`, an LSP, cross-compilation targets,
and prebuilt binaries are planned. The tool is written in Python today, like
the stage-zero compiler, and will move to ESH with it.
