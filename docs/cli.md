# The `esh` command

`esh` is the ʃ# toolchain manager and build tool, in the spirit of Cargo. It
runs on Linux, macOS, and Windows.

**Requirements:** Python 3.10+, a C compiler (GCC or Clang; on Windows,
LLVM/Clang or MinGW-w64 GCC; MSVC is not supported), and git for updates.
SDL2 is only needed for `std.ui.window`.

## Install

```sh
git clone https://github.com/XenoTechWorks/esh-lang
cd esh-lang

# Linux / macOS
./install.sh                    # links ~/.esh/bin/esh to this checkout
export PATH="$HOME/.esh/bin:$PATH"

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
| `esh build [--release] [file.esh]` | Build into `target/debug` or `target/release` |
| `esh run [--release] [file.esh] [-- args]` | Build and run |
| `esh test [filter]` | Build and run `tests/*.esh`; compare stdout with `tests/<name>.out` |
| `esh add <name> <source>` | Add a dependency (`../path`, `github:owner/repo@v1.0`) |
| `esh fetch [--update]` | Download git dependencies; `--update` moves them to the newest matching commit |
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
and prebuilt binaries are planned. The tool is written in Python today, like
the stage-zero compiler, and will move to ESH with it.
