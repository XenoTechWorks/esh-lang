# ʃ#

**ʃ#** (pronounced “esh-sharp”) is a systems programming language focused on:

- **Clarity** — readable, low-ceremony syntax
- **Safety** — memory safety by default (ownership, borrowing, lifetimes)
- **Speed** — performance competitive with C++ / Rust / Zig
- **Power** — capable of real systems work (engines, kernels, tools)

It aims for Rust-level guarantees with significantly better ergonomics.

## Design Goals

- **No garbage collector, ever.** Deterministic destruction (RAII): memory is
  freed at scope exit, or manually inside `unsafe`
- General purpose, not tied to one niche: kernels, tools, apps, games
- Object-oriented *and* data-oriented styles in one language
- Ownership + borrowing + lifetimes (mostly inferred)
- Explicit allocation visibility (`!alloc` effect)
- Controlled `unsafe` for low-level work, plus a freestanding (no libc) mode
- Clean, modern syntax (inspired by the better parts of C# and others)
- Java-style packages: `package a.b`, `import a.b.Name`, `import a.b.*`
- Both `#` and `//` comments supported

## Current Status

An early **stage-zero compiler** builds ESH into native executables (or
freestanding object files) through C11. Today it supports:

- **Core:** functions, inference, `if`/`while`/`for`/`match`, `break`/`continue`,
  constants, string interpolation
- **Data-oriented:** `i8`…`u64`, `isize`/`usize`, `f32`/`f64`, fixed arrays
  `[T; N]`, structs nested by value (struct-of-arrays), bit operations,
  checked and wrapping arithmetic, `packed struct`, `size_of<T>()`
- **Object-oriented:** methods, `static` and `mut` methods, `priv` members,
  interfaces with dynamic dispatch through `&Interface`
- **Generics:** generic functions and structs, inference, bounds
  (`T: Number`, `T: SomeInterface`), monomorphized with no runtime cost
- **Memory:** automatic `List<T>` / `Box<T>` / owning structs with `move`,
  read-only borrows, and `drop()` destructors (RAII); manual `Ptr<T>`, `alloc`,
  `free` inside `unsafe`
- **Systems:** `extern` C functions, `export` symbols, `asm`, volatile access,
  `--freestanding` kernel builds
- **Packages and std:** Java-style packages; `std.math`, `std.text`, `std.mem`,
  `std.bits`, `std.io`, `std.process`, `std.fs`, `std.collections` (`Stack`,
  `Queue`, `HashMap`)
- **UI:** `std.ui` immediate-mode widgets on a pixel canvas (works in kernels
  too), `std.ui.window` for desktop windows via SDL2, `std.ui.image` screenshots

```sh
git clone https://github.com/XenoTechWorks/esh-lang && cd esh-lang
./install.sh                      # Windows: .\install.ps1
# Open a new terminal, or run the activation command printed by the installer.
esh new hello && cd hello
esh run                           # also: esh check, esh build --release, esh test
esh update                        # update compiler + std
```

The `esh` command works like Cargo; see [docs/cli.md](docs/cli.md). The
installer adds `esh` to PATH for future Bash, Zsh, Fish, and POSIX shell sessions.
The examples can also be run directly with `esh`:

```sh
esh run examples/oop.esh
esh run examples/dod.esh
esh run examples/packages/app/Main.esh
esh build examples/kernel/kernel.esh --freestanding
esh run examples/ui/demo.esh     # needs SDL2
```

Developers run the tests with `cargo test --release` and `sh tests/installer.sh`.

![std.ui screenshot](docs/images/std-ui.png)

Requires Rust (`cargo`, to build the toolchain once) and a C11 compiler (GCC or
Clang) for native builds. No third-party Rust crates. See [bootstrap documentation](docs/bootstrap.md)
for the full language reference, limitations, and the self-hosting plan.

Not yet implemented: closures, `Box<Interface>`, explicit lifetime annotations,
and allocation effects. Views (`str` taken from an owned value) are borrow
checked like Rust references, and `Option`/`Result` replace null and sentinels. The stage-zero
compiler is written in Rust to bootstrap an implementation written in ESH.

## Inspiration

- Rust (safety model & performance)
- C# (readable syntax, without the using-list pain)
- Zig (explicitness & systems focus)
- Vanta (ownership + effects experiments)

## Roadmap (rough)

1. Finalize core language design & specification
2. Minimal compiler / interpreter
3. Core standard library
4. Self-hosting path
5. Tooling (formatter, LSP, package manager)

## License

Apache-2.0; see [LICENSE](LICENSE).

---

![Apache Logo](screenshot_2026-10-28_20-29-05-removebg-preview.png)
