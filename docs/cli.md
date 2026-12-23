# The `esh` command

`esh` is the ʃ# toolchain manager and build tool, in the spirit of Cargo. It
runs on Linux, macOS, and Windows.

**Requirements:** Rust (`cargo`, to build `esh` itself), a C compiler (GCC or Clang; on Windows,
LLVM/Clang or MinGW-w64 GCC; MSVC is not supported), and git for updates.
SDL2 is only needed for `std.ui.window`.

## Install

```sh
git clone https://github.com/XenoTechWorks/esh-lang
cd esh-lang

# Linux / macOS
./install.sh                    # links ~/.esh/bin/esh to this checkout
# Open a new terminal or run the activation command printed by the installer.

# Windows (PowerShell)
.\install.ps1                   # adds <checkout>\bin to your user PATH
```

Or install without keeping a checkout yourself:
`ESH_REPO=https://github.com/XenoTechWorks/esh-lang sh install.sh` (uses
`ESH_CHANNEL=nightly` by default; set `ESH_CHANNEL=v0.1.0` for the release).
Set `ESH_REPO=<git url>` (and optionally `ESH_CHANNEL=stable|nightly`) to
clone a fresh toolchain into `~/.esh/toolchain` instead. Run `esh doctor` to
confirm everything is in place.

## Commands

| Command | What it does |
|---|---|
| `esh new <name> [--bin\|--lib\|--gui\|--kernel]` | Create a project from a template |
| `esh init [name]` | Create a project in the current directory |
| `esh check [files...]` | Type-check the project (or files) without building |
| `esh build [--release] [folder\|file.esh]` | Build a project folder or file into `target/debug` or `target/release` |
| `esh run [--release] [folder\|file.esh] [-- args]` | Build and run a project folder or file |
| `esh test [filter] [--no-cache]` | Run `test` blocks from `src/` and `tests/*.esh`, and run `tests/*.esh` programs (stdout compared with `tests/<name>.out`); the filter matches test names and file names |
| `esh add <name> <source>` | Add a dependency (`../path`, `github:owner/repo@v1.0`) |
| `esh fetch [--update]` | Download git dependencies; `--update` moves them to the newest matching commit |
| `esh clean` | Remove `target/` |
| `esh emit-c [file.esh]` | Print the generated C |
| `esh std` | List standard library packages |
| `esh update [--channel stable\|nightly] [--check]` | Update the compiler and std library |
| `esh version [-v]` / `esh --version` | Toolchain version and channel |
| `esh doctor` | Check the C compiler, git, cargo, and SDL2 |

Commands work from any directory inside a project; `esh` searches upward for
`esh.toml`. Single files work without a project: `esh run script.esh`.

**Nothing is redone when nothing changed.** `esh check` remembers the files it
read (and the package folders they came from) and answers at once while they
are unchanged. `esh build`, `esh run`, and `esh test` skip the C compiler when
the generated C, the compiler, and the flags are the same as last time.
`esh test` repeats the report of a test program whose C code is unchanged since
it last passed, marked `(cached)`; pass `--no-cache` when tests read files or
the environment. `esh clean` removes all of it.

Build a whole project using its `esh.toml`, entry point, imports, and dependencies:

```sh
esh new hello
esh build hello             # hello/target/debug/hello
esh build --release hello   # hello/target/release/hello
cd hello
esh build                   # builds the current project
```

An explicit folder must contain `esh.toml`. With no path, `esh build` also
works from subdirectories of the project. Windows executables end in `.exe`.

Build status goes to stderr, keeping program stdout clean. For example,
`esh run` prints the package version and location, profile settings, elapsed
build time, local completion date and time with timezone, and the command run:

```text
  hello@0.1.0
  /home/me/hello
  debug / no optimization, debug symbols
  2026-12-18 18:30:00 EST
  -- build completed in 0.50 seconds --
  launch  target/debug/hello

  -- output --
Hello from hello!

  -- program finished / 0.01 seconds --
```

`--release` reports `release / optimized`. Single-file
builds show the source name and path instead of a package version.
Running `esh` without arguments opens a command guide. Terminal colors honor
`NO_COLOR`; redirected program output contains only what your program prints.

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
shapes = "../shapes"                            # local path
geometry = "github:owner/geometry@v1.2"         # GitHub at a tag, branch, or commit
widgets = "github:owner/widgets"                # GitHub default branch
mathx = { git = "https://gitlab.com/o/mathx.git", branch = "main" }   # any git host
```

- `src/` is the package root: package `geometry.shapes` lives in
  `src/geometry/shapes/`.
- A **lib** project has no `main`; `esh build` and `esh check` type-check
  every file in `src/`. Other projects use it through `[dependencies]`.
- **Profiles:** debug builds use `-O0 -g`; `--release` uses `-O2`.
- Libraries requested by packages with `link "SDL2"` are linked
  automatically.

## Dependencies from GitHub

There is no central package registry; **a GitHub repository is a package**.
Any repository with an `esh.toml` and a `src/` directory (usually a `lib`
project) can be used:

```sh
esh add geometry github:owner/geometry@v1.2
esh run          # fetches automatically on first use
```

- Repositories are cloned once into `~/.esh/git/` (override with
  `ESH_HOME`) and shared between projects.
- `esh.lock` records the exact commit of every git dependency. Commit it, so
  everyone builds the same code; builds work offline once fetched.
- `esh fetch --update` moves dependencies to the newest commit matching their
  tag/branch and rewrites the lock file.
- Private repositories work with your normal git credentials (SSH keys or a
  credential helper). Use `{ git = "git@github.com:owner/repo.git" }` for SSH.
- To publish a library: push it to GitHub and tag releases (`git tag v1.0 &&
  git push --tags`). Others depend on `github:you/library@v1.0`.
- Dependencies of dependencies are fetched too.

## Updating

The compiler and standard library ship together, so `esh update` updates
both. It requires the toolchain to be a git checkout (the install scripts set
this up) without local changes.

- **nightly** follows the `nightly` branch.
- **stable** checks out the newest `v*` release tag.

`esh update --check` reports whether an update exists without changing
anything.

## Not yet

A central package registry (GitHub repositories serve this role for now), `esh fmt`, `esh doc`, an LSP, cross-compilation targets,
and prebuilt binaries are planned. The tool is written in Rust, together with the
stage-zero compiler, and will move to ESH with it.
