# ESH stage zero

This is an executable starting point, not the complete language specification.
The repository's existing name **ʃ#** (esh-sharp) is retained in the README;
the bootstrap CLI uses ASCII `esh` and source files use `.esh`.
Syntax below is provisional and deliberately small.

## Requirements and commands

Python 3.10+ runs the bootstrap compiler. Building/running also needs a C11
compiler (`cc`, GCC, or Clang) on a POSIX system. No Python packages or network
access are required. Run from the repository root:

```sh
python3 bootstrap/esh.py check examples/hello.esh
python3 bootstrap/esh.py emit-c examples/hello.esh -o /tmp/hello.c
mkdir -p build
python3 bootstrap/esh.py build examples/hello.esh -o build/hello
./build/hello
python3 bootstrap/esh.py run examples/fibonacci.esh
python3 bootstrap/esh.py run examples/hello.esh --cc clang
python3 -m unittest discover -s tests -v
```

`check` lexes, parses, and type-checks without invoking a C compiler. `emit-c`
writes C to stdout unless `-o` is supplied. `build` defaults to an executable
named after the source stem in the current directory. `run` builds in a temporary
directory and propagates the program's exit code. Diagnostics include file,
line, column, and a source caret. `--cc` accepts an executable, not shell flags.

## Implemented syntax

```esh
func add(a: i64, b: i64) -> i64 {
    return a + b
}

func main() {
    let greeting: str = "Hello from ʃ!"
    print(greeting)
    let mut count = 0
    while count < 3 {
        if count == 1 {
            print(true)
        } else {
            print(add(count, 10))
        }
        count = count + 1
    }
}
```

- `func`, typed parameters, optional `->` result (otherwise `void`).
- Required `func main()` with no parameters or return type.
- `let` is immutable; `let mut` permits reassignment. Initializers are required.
- Types: signed `i64`, `bool`, immutable UTF-8 string literals (`str`).
- Type inference for locals, optional `: type` annotation.
- Braced blocks, lexical scopes, `if` / `else if` / `else`, `while`, `return`.
- Direct function calls, forward references, and recursion. Parameters are immutable.
- Arithmetic `+ - * / %`, comparisons `== != < <= > >=`, boolean `! && ||`.
- Parentheses and conventional operator precedence. Conditions must be boolean.
- Expressions and call arguments evaluate left to right; booleans short-circuit.
- `print(value)` prints one string, integer, or boolean followed by a newline.
- `List<T>` supports `add`, `len`, `get`, `set`, `pop`, and `clear` for copyable
  scalar, enum, and struct values. Mutating methods require `let mut`; storage
  is released automatically at scope exit.
- Owned lists can cross function boundaries by value. `move value` explicitly
  transfers ownership; using the old binding afterward is a compile error, and
  the final owner releases the allocation. Moves inside control flow remain
  blocked until path-sensitive ownership checking is implemented.
- Functions can inspect lists without taking ownership through `&List<T>`
  parameters. Callers pass `&values`; these borrows allow `len` and `get`, but
  cannot mutate, escape through a return, or outlive the call yet.
- `File.read_bytes(path)` reads a file in binary mode into an owned `List<i64>`
  and reports open, read, or close failures. This is a bootstrap representation;
  a compact byte-buffer type is planned.
- `List<i64>.slice_eq(start, length, expected)` performs the same checked,
  allocation-free comparison on byte lists, allowing file-backed lexing.
- Copyable `struct` values support named construction and field access. Fields
  currently use `i64`, `bool`, `str`, or enum types so they never hide heap ownership.
- Typed `enum` values use `Type.Variant` syntax, can be copied, stored in structs,
  passed to functions, returned, and compared with values of the same enum type.
- `match` handles enum values with checked `Type.Variant => { ... }` arms. Every
  variant must appear exactly once, so missing and duplicate cases are compile errors.
- `#` and `//` line comments. Statements end at a newline or semicolon (or `}`).
- Identifiers are ASCII letters/digits/underscores and cannot start with a digit.
- Strings use JSON-style escapes; embedded NUL and surrogate code points are rejected.
  Strings compare by byte content. `text.len()` returns the UTF-8 byte length and
  `text.byte_at(index)` returns one unsigned byte as `i64`, trapping out of bounds.
  `text.slice_eq(start, length, expected)` compares a checked byte range without
  allocating a new string, which is useful for lexers and protocol parsers.
  Braces in strings are literal: no interpolation yet.

Integer overflow traps at runtime, as does division/remainder by zero. Division
truncates toward zero; remainder follows the dividend's sign. `INT64_MIN % -1`
is zero. Generated C uses checked helpers rather than signed-overflow undefined
behavior. String storage is static, with no dynamic allocation exposed to ESH.

## Compiler structure

`bootstrap/esh.py` has distinct lexer, parser/AST, semantic checks, and C emission
components. Function signatures are collected before bodies, enabling forward
calls. Semantic checks validate scopes, mutability, types, call arity, and return
paths before an executable is built. C identifiers are prefixed/generated so ESH
names cannot collide with C keywords or the runtime. Temporaries preserve ESH
evaluation order, including short-circuit expressions and loop conditions.

The return analysis is conservative: non-void functions must have an explicit
return on every statically recognized path. An infinite loop is not treated as
proof of return. Expressions cannot span newlines yet, and the parser stops at
the first error. This is intended for small bootstrap programs, not untrusted
source or production workloads.

## Not implemented

Imports/packages, `i32` and other numeric widths, floats, string interpolation,
UTF-8 code-point iteration, arrays, owned collection elements, owned struct
fields, user-defined methods, file writing and process I/O,
FFI, borrowing/lifetimes, general destructors, allocation effects, `unsafe`,
formatter, LSP, package manager, or incremental builds.

In particular, **the README's planned Rust-level guarantees are not implemented**.
Stage zero only exposes scalar values and static strings; it does not implement
a borrow checker. Unsupported packages fail rather than silently doing nothing.

## Path to writing the compiler in ESH

1. **Stage zero (this change):** Python → checked C11 → native executable.
   Establish executable syntax and regression tests. `examples/lexer_seed.esh`
   is a working ESH character-classification seed, not a full lexer.
   `examples/lexer_tokens.esh` is the first stage-one foundation: it scans
   bytes loaded from a real file into typed, positioned `Token` structs,
   recognizes language keywords without allocating substrings, and returns
   `List<Token>`.
2. **Bootstrap runtime:** add byte buffers/indexing, growable collections, structs,
   file input/output, process invocation, and a small, explicit allocation model.
   Implement the necessary ownership rules before exposing owning heap values.
3. **Stage one:** port source locations, tokens, lexer, parser, and diagnostics to
   ESH one component at a time. Run the same acceptance/rejection corpus through
   both implementations. Keep Python as the trusted seed until parity.
4. **Self-hosting:** compile the ESH compiler with stage zero, then use that binary
   to rebuild itself. Require stage-one/stage-two generated-C equivalence and
   executable tests; do not claim self-hosting merely because ESH files exist.
5. **Beyond bootstrapping:** expand safety checks, standard libraries, modules,
   tooling, and backend optimizations. A later native backend can replace C
   without replacing the front end.

The aim is to make ESH the primary implementation language. Python is a small
bootstrap dependency, not the planned permanent compiler implementation.
