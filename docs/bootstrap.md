# ESH stage zero

This is an executable starting point, not the complete language specification.
The language is **ʃ#** (esh-sharp); the CLI uses ASCII `esh` and source files
use `.esh`. Syntax is provisional.

ESH is a general-purpose systems language: the same compiler targets ordinary
programs, tools, games, and freestanding kernels. **It never uses a garbage
collector.** Memory is freed deterministically, either automatically at scope
exit or manually inside `unsafe`.

## Requirements and commands

The stage-zero compiler is written in Rust (standard library only, no crates)
and is part of the `esh` binary. Building it needs Rust (`cargo`); building and
running ESH programs also needs a C11 compiler (`cc`, GCC, or Clang). No network
access is required. Run from the repository root:

```sh
esh check examples/hello.esh
esh emit-c examples/hello.esh -o /tmp/hello.c
esh build examples/hello.esh -o build/hello
esh run examples/oop.esh
esh run examples/packages/app/Main.esh
esh build examples/kernel/kernel.esh --freestanding
cargo test --release      # compiler, CLI and std tests
sh tests/installer.sh     # installer test (POSIX)
```

| Option | Meaning |
|---|---|
| `-o PATH` | output file |
| `-r` / `--release` | optimize (`-O2`); the default is a debug build (`-O0 -g`) |
| `--cc EXE` | C compiler executable (default: `$CC`, then `cc`, `clang`, `gcc`) |
| `-I DIR` / `--path DIR` | extra package root, repeatable |
| `--freestanding` | no libc; `build` produces an object file (`.o`) |
| `--cflag FLAG` | pass a flag to the C compiler, e.g. `--cflag=-mno-red-zone` |

`check` type-checks without a C compiler. `emit-c` writes C. `build` makes an
executable (or an object file when freestanding). `run` builds into
`target/` and propagates the exit code; arguments after `--` go to the program. Diagnostics include file,
line, column, and a caret.

## Packages and imports (Java style)

```esh
package geometry.shapes          # optional; must be the first line

import std.math.*                # every declaration in a package
import std.text.to_upper         # one declaration
import "local/helpers.esh"       # a single file, relative to this one
```

- Package `a.b` is the directory `a/b/` under a package root. Every `.esh` file
  in that directory must declare `package a.b`, and they all share one package.
- Package roots are searched in order: the program's source root, each `-I`
  directory, then the bundled library (for `std.*` only).
- If the root file declares `package app` and lives in `src/app/Main.esh`, the
  source root is `src/`, and the rest of package `app` is loaded too.
- Files in the same package see each other's declarations without imports.
- Name lookup order: explicit imports, then the current package, then
  wildcard imports. A name supplied by two wildcard imports is an
  **ambiguous** error when used; fix it with an explicit import.
- Files without `package` are in the default package (like Java).

See `examples/packages/` for a two-package program.

## Standard library (`std`)

The standard library is ordinary ESH source in `std/`:

| Package | Contents | Builds |
|---|---|---|
| `std.math` | `PI`, `TAU`, `E`; `sqrt`, `pow`, `floor`, `ceil`, `round`, `trunc`, trigonometry and hyperbolics, `exp`, `log`, `log2`, `log10`, `hypot`, `cbrt`, `fmod`, `lerp`, `remap`, `smoothstep`, `approx_eq`, `is_nan`; integers: `gcd`, `lcm`, `isqrt`, `ipow`, `mod_pow`, `is_prime`, `factorial`, `binomial`, `div_floor`, `mod_floor`, `div_ceil`; lists: `mean`, `variance`, `std_dev`, `median`, `percentile`; `Complex` with `fft`, `ifft` (any length), `convolve`, `power_spectrum`; `Rational` exact fractions (`approximate`, `to_decimal`, `parse_rational`) | hosted |
| `std.text` | `String` (owned, growable: push, number formatting, find, replace, trim, split, parse); `format_shortest` and `format_js` (shortest round-trip floats); views without copying: `split`, `split_n`, `words`, `lines`, `before`, `after`, `trim_view`, `without_prefix`; `join`, `wrap`, `format_thousands`, `format_bytes`, `equals_ignore_case`; `str` helpers: `find`, `replace`, `field`, `line`, `parse_i64_or`, `parse_f64_or`, UTF-8 `decode_char`/`char_count`; ASCII classification `is_digit`, `is_space`, ...; case conversion (`snake_case`, `camel_case`, `pascal_case`, `kebab_case`, `constant_case`, `title_case`), `slugify`, `ascii_fold` | all (String needs heap hooks when freestanding) |
| `std.mem` | `copy`, `fill`, `zero`, `equal` over `Ptr<u8>` | all |
| `std.bits` | `count_ones`, `is_power_of_two`, `align_up`, `align_down`, `bit`, `has_flag` | all |
| `std.io` | `write_out`, `write_line`, `write_i64`, `eprint`, `flush`, `read_line`, `prompt`, `confirm`, `prompt_i64`, buffered `Stdin` reader | hosted |
| `std.process` | `exit`, `abort`, `run`, `succeeds`, `capture` (stdout + exit code), `output_of`, `shell_quote` | hosted |
| `std.collections` | `Stack<T>`, `Queue<T>`, `Deque<T>`, `HashMap<K, V>` (get, set, add, remove, keys, values), `HashSet<T>` (union, intersection, difference), `Heap<T>` (priority queue), `BitSet`, `Trie` (prefix search, autocomplete, longest prefix), `IntervalSet` (merged ranges: union, intersection, gaps, free slots), `LruCache<K, V>` | all (needs heap hooks when freestanding) |
| `std.fs` | `read_text`, `write_text`, `append_text`, `exists`, `file_size`, `remove`, `rename`, `copy_file`, `read_bytes`, `write_bytes`; `InputFile` (buffered lines/bytes) and `OutputFile` (create/append), both close on drop | hosted |
| `std.env` | `arg_count`, `arg`, `args`, `has_flag`, `option_or` (`--name v` / `--name=v`), `var_or`, `has_var`, `os`, `home_dir`, `temp_dir` | hosted |
| `std.path` | `join`, `parent`, `file_name`, `stem`, `extension`, `with_extension`, `is_absolute`, `component`, `normalize` | all |
| `std.time` | `now_ms`, `now_seconds`, `monotonic_ns`, `elapsed_ns`, `sleep_ms`, `now_utc`, `today`; `Date`, `DateTime` (UTC calendar, ISO 8601), `parse_date`, `format_duration`; the `clock` service with `SystemClock` and `FixedClock` | hosted |
| `std.random` | `Random`: seeded or fresh; `int`, `below`, `next_f64`, `float`, `chance`, `coin`, `gaussian`, `normal`, `exponential`, `permutation`, `shuffled`, `sample`, `weighted`, `split` | hosted |
| `std.hash` | `fnv1a_64`, `mix64`, `combine`, `crc32` and `Crc32`, `adler32`, `xxh32`, `xxh64` and `Xxh64`, `sha256` and incremental `Sha256`, `sha512`, `sha1`, `md5` (with incremental forms), `hmac_sha256`/`512`/`1`, `pbkdf2_sha256`, `constant_time_equals`, `Blake2b` (keyed or not), `Sha3` (224-512) and SHAKE128/256 | all |
| `std.encoding` | `hex_encode`/`hex_decode`, `base64_encode`/`base64_decode` (standard and URL-safe), `url_encode`, `form_encode`, `url_decode` ; base32, base32hex, base58, Z85 | all |
| `std.json` | `JsonWriter` (compact or pretty), `JsonReader` (streaming pull parser, strict RFC 8259), `quote`, `unescape`, `is_valid`, `JsonDoc` (a tree: `parse`, `find("a.b[2]")`, typed getters, editing, `to_json`) | hosted |
| `std.csv` | `parse`, `parse_with` (any separator), `parse_line`, `format_field`, `format_row`, `CsvWriter` | all |
| `std.regex` | `Regex.compile` (linear-time; classes, `\d \w \s \b`, groups, alternation, greedy and lazy repetition), `is_match`, `matches_all`, `find`, `find_all`, `count`, `replace_all`, `split`, `escape` | all |
| `std.bigint` | `BigInt`: `parse`, `add`, `sub`, `mul`, `div`, `rem`, `pow`, `gcd`, `factorial`, `compare`, `to_i64`, `to_string` | all |
| `std.geometry` | `Vec2`, `Vec3`, `Rect`, `Circle`, `Segment`, `Transform` (2D affine), `polygon_area`, `polygon_contains`, `convex_hull` | hosted |
| `std.graph` | `Graph` (directed or undirected, weighted): BFS, DFS, `shortest_path`, `shortest_paths` (Dijkstra), `topological_order`, `has_cycle`, `components`, `spanning_tree_weight`; `UnionFind` | all |
| `std.bytes` | `ByteWriter` and `ByteReader`: integers in either byte order, floats, LEB128 varints (zigzag for signed), length-prefixed strings | all |
| `std.args` | `ArgParser`: flags and options (long, short, grouped, `--name=value`, `--`), defaults, generated help; `ParsedArgs` | all |
| `std.semver` | `Version` (parse, compare by precedence, bump), `satisfies` with `^ ~ = < <= > >= x *` ranges | all |
| `std.uuid` | `Uuid`: `random` (version 4), `from_random`, `parse`, `to_string`, `version` | hosted for `random` |
| `std.ini` | `Ini`: `parse`, `get`, `get_i64`, `get_f64`, `get_bool`, `set`, `remove`, `section_names`, `to_text` | all |
| `std.compress` | `deflate`, `inflate`, `gzip`, `gunzip`, `zlib_compress`, `zstd_decompress` and `zstd_decompress_limit` (Zstandard frames from the zstd tool at any level), `zstd_compress`, `lz4_compress`, `lz4_decompress` (LZ4 frames, readable by the lz4 tool), `lz4_compress_block`, `zlib_decompress` (output within a few percent of `gzip -9`; damaged input returns None) | all |
| `std.toml` | `parse_toml`: TOML 1.0 into a `JsonDoc` (tables, arrays of tables, inline tables, all string and number forms) | all |
| `std.yaml` | `parse_yaml`: YAML 1.2 configuration into a `JsonDoc` (block and flow collections, every scalar style, block scalars with chomping, anchors, aliases, merge keys); one document | all |
| `std.unicode` | `text_width` and `char_width` (terminal columns: wide CJK and emoji, zero-width marks), `fit_width`, `pad_width`, `center_width`, `uppercase`, `lowercase`, `titlecase`, `is_letter`, `code_points`, `reverse_text` | all |
| `std.dotenv` | `parse_dotenv`: `.env` files with quoting, multi-line values, `${NAME:-default}` expansion; `DotEnv` get, set, write back | all |
| `std.frame` | `Frame`: CSV-backed data tables with `where_equals`, `where_number`, `where_contains`, `select`, stable `sort_by`, `group_by` (count, sum, mean, min, max, first, distinct), `join`, `distinct`, `to_csv`, `to_table` | all |
| `std.jobs` | `JobGraph`: dependency-respecting run order with priorities, parallel `waves`, cycle reports, `critical_length`, `critical_path`, `schedule_length(workers)` | all |
| `std.cbor` | `CborWriter` (shortest heads and floats, indefinite items, tags), `CborReader` (pull reader that checks well-formedness), `cbor_diagnostic` (RFC 8949 diagnostic notation), `cbor_from_json`, `cbor_to_json` | hosted |
| `std.qr` | `QrCode.encode` (versions 1-40, four ECC levels, numeric, alphanumeric or byte mode, best mask), `to_text`, `to_compact_text`, `to_image`, `to_svg` | hosted |
| `std.decimal` | `Decimal`: exact decimals of any size (`parse`, `add`, `sub`, `mul`, `div` and `rescale` with seven `Rounding` modes, `allocate`, `to_grouped`) | all |
| `std.ratelimit` | `TokenBucket`, `SlidingWindow`, `Backoff` (exponential with full jitter), `CircuitBreaker`; all take the time as an argument | all |
| `std.glob` | `glob_match` (`*`, `**`, `?`, classes; `/` separates), `fnmatch` (POSIX, matches glibc), `filter_paths`, `literal_prefix` | all |
| `std.http` | HTTP/1.1 `parse_request`, `parse_response`, `Request`, `Response`, `Headers` (case-insensitive), `message_length` for socket readers, chunked encoding | all |
| `std.xml` | `XmlDoc`: well-formedness-checked parsing, `find("a/b")`, `elements`, `descendants`, `attribute`, `text`, editing, writing | all |
| `std.cron` | `Cron.parse` (five fields, names, steps, `@daily` shortcuts), `matches`, `next_after`, `upcoming` | all |
| `std.sketch` | `BloomFilter`, `HyperLogLog` (mergeable distinct counts), `CountMinSketch` | hosted |
| `std.shell` | `split_words` (POSIX quoting rules), `quote`, `quote_all` | all |
| `std.image` | `Image` and `Rgba`: drawing (lines, rectangles, circles, alpha blending), crop, resize, PNG read and write (every color type and bit depth), PPM, BMP | hosted |
| `std.search` | `SearchIndex`: inverted index with BM25 ranking, `search` (any word), `search_all` (every word), stop words, removal; `tokenize`, `highlight` | all |
| `std.geo` | `LatLon`: haversine distance, bearing, destination, midpoint, cross-track distance, DMS text; `GeoBox`; geohash encode, decode and neighbours | hosted |
| `std.markdown` | `to_html`: CommonMark headings, lists, quotes, fences, emphasis, links, images; raw HTML is escaped | all |
| `std.fuzzy` | `levenshtein`, `damerau_levenshtein`, `hamming`, `lcs_length`, `jaro_winkler`, `fuzzy_score`, `fuzzy_rank`, `closest`, `soundex` | all |
| `std.stats` | `Summary` (one-pass, mergeable), `quantile`, `iqr`, `mode`, `correlation`, `rank_correlation`, `linear_fit`, `Histogram`, `z_scores`, `normal_cdf` | hosted |
| `std.url` | `Url`: `parse`, parts, `query_value`, `segments`, `resolve` (RFC 3986), `to_string`; `QueryBuilder` | all |
| `std.diff` | `diff_lists` (Myers), `unified_diff` (applies with `patch`), `distance`, `similarity` | all |
| `std.matrix` | `Matrix`: arithmetic, `transpose`, `pow`, `determinant`, `inverse`, `solve`, `least_squares`, `rank`; `polyfit` | hosted |
| `std.template` | `Template.compile` (Mustache-style variables, sections, inverted sections, lists), `render`, `escape_html` | all |
| `std.table` | `Table`: columns aligned by terminal width (CJK and emoji count two), rendered plain, ASCII, box-drawing or Markdown | all |
| `std.color` | `Rgb`: hex, HSL, HSV, `mix`, `lighten`, `luminance`, `contrast_ratio`, terminal colors | hosted |
| `std.ui` | `Canvas`, `Font`, `Theme`, `Input`, `Ui` immediate-mode widgets | all |
| `std.ui.window` | `Window` (SDL2): events, present a canvas | hosted, links SDL2 |
| `std.ui.image` | `save_bmp`, `save_ppm` | hosted |

Built into the compiler rather than `std`: `print`, `panic`, `List<T>`,
`Box<T>`, `Ptr<T>`, `File.read_bytes`, and the numeric methods listed below.

A package can request a C library with a top-level `link "SDL2"`; any
program importing that package is linked with `-lSDL2` automatically.

## Core syntax

```esh
func add(a: i64, b: i64) -> i64 {
    return a + b
}

func main() {
    let greeting: str = "Hello from ʃ!"
    print(greeting)
    let mut count = 0
    while count < 3 {
        print(add(count, 10))
        count = count + 1
    }
    for i in 0..3 {
        if i == 1 { continue }
        print(f"i={i}")
    }
}
```

- `func`, typed parameters, optional `-> result`. Hosted programs need `func main()`.
- `let` is immutable; `let mut` permits reassignment. Locals infer their type.
- `if` / `else if` / `else`, `while`, `for name in start..end` (end exclusive),
  `break`, `continue`, `return`, `match` over enums (must be exhaustive).
- `const NAME: Type = literal` at top level. A constant may also be a
  read-only lookup table of number or bool literals,
  `const PRIMES: [i64; 4] = [2, 3, 5, 7]`, stored once as static data.
- `#` and `//` comments. Statements end at a newline or `;`. Arguments and
  array literals may span lines inside `(...)` and `[...]`.
- `print(value)` prints numbers, bools, and strings. `print(f"x={x + 1}")`
  interpolates expressions; `{{`/`}}` are literal braces.

## Numbers and data-oriented features

| Types | Notes |
|---|---|
| `i8 i16 i32 i64 isize` | signed |
| `u8 u16 u32 u64 usize` | unsigned (`usize` = pointer-sized) |
| `f32 f64` | IEEE-754 |

- Integer literals: `255`, `0xFF`, `0b1010`, `1_000_000`. A literal takes the
  type it is used as (`let x: u8 = 200`); out-of-range literals are errors.
  Otherwise literals are `i64` / `f64`.
- No implicit conversions between numeric types. Use `x.to_u8()`,
  `n.to_f64()`, etc. (checked: trap if the value does not fit), or
  `x.as_u8()` (integer-to-integer truncation, no check).
- Arithmetic traps on overflow, division by zero, and out-of-range shifts.
  Use `a.wrapping_add(b)`, `wrapping_sub`, `wrapping_mul` for modular math.
- Bit operators: `& | ^ ~ << >>` (integers only). Bitwise operators bind
  tighter than comparisons, so `x & MASK == 0` means `(x & MASK) == 0`.
- Numeric methods: `abs()` (signed and float), `min(x)`, `max(x)`, `clamp(lo, hi)`.
- Fixed arrays `[T; N]` live inline (stack or inside structs): literals
  `[1, 2, 3]` and `[0.0; 1024]`, checked indexing `a[i]`, `a.len()`.
- Structs can nest other structs and arrays by value, so struct-of-arrays
  layouts are natural:

```esh
struct Particles {
    x: [f32; 1024]
    y: [f32; 1024]
    alive: [bool; 1024]
}
```

- `size_of<T>()` and `align_of<T>()` return `usize`.
- `packed struct` removes padding (hardware descriptors, file formats).

See `examples/dod.esh`.

## Generics

```esh
struct Pair<A, B> {
    first: A
    second: B
    func swap() -> Pair<B, A> { return Pair<B, A>(first: self.second, second: self.first) }
}

func largest<T: Number>(a: T, b: T) -> T {
    if a > b { return a }
    return b
}

func describe<T: Named>(thing: &T) -> str { return thing.name() }

let p = Pair(first: 1, second: "one")     # type arguments inferred
let big = largest(small_u8, 7)            # T = u8; literal adapts
let f = largest<f64>(1.5, 2.5)            # explicit type arguments
let mut stack = Stack<str>.new()          # static method on a generic type
```

- Generic functions and generic structs (with methods). Interfaces and
  individual methods cannot be generic yet.
- **Monomorphized**, like C++ templates and Rust: each set of type arguments
  produces its own specialised code. There is no boxing and no runtime cost.
- Type arguments are inferred from arguments and field values; literals adopt
  the type the other arguments establish, and default to `i64`/`f64`.
- Bounds: `T: SomeInterface`, or the built-in groups `T: Number`,
  `T: Integer`, `T: Float`. Bounds are checked when a generic is used.
- Bodies are checked per instantiation, like C++ templates: an operation
  that does not exist for the chosen type (say `<` on a struct) is reported
  inside the generic body when that instantiation is compiled.
- Every value has `hash() -> u64` for numbers, bool, str, and enums (used by
  `HashMap`).

## Object-oriented features

```esh
interface Shape {
    func area() -> f64
}

struct Circle : Shape {
    radius: f64
    func area() -> f64 { return 3.14159 * self.radius * self.radius }
}

struct Account {
    priv balance: i64                         # private to Account's methods
    static func open() -> Account { return Account(balance: 0) }
    mut func deposit(amount: i64) { self.balance = self.balance + amount }
    func balance() -> i64 { return self.balance }
}

func describe(shape: &Shape) { print(shape.area()) }   # dynamic dispatch

func main() {
    let circle = Circle(radius: 2.0)
    describe(&circle)
    let mut account = Account.open()
    account.deposit(10)
}
```

- Methods are declared inside the struct and use `self`.
  - plain `func` methods get read-only `self`;
  - `mut func` methods may modify `self` and require a `let mut` receiver;
  - `static func` methods are called as `Type.name(...)`.
- `priv` fields and methods are visible only inside that struct's methods.
  A struct with private fields can only be constructed by its own methods.
- `interface` lists method signatures. A struct opts in with `: Interface`;
  the compiler checks every method matches. `&Interface` is a borrowed
  "fat pointer" (data + vtable); calls through it dispatch dynamically.
- **No class inheritance** — use interfaces and composition. This keeps
  memory layout plain and predictable.
- Objects are plain values: no hidden headers, no GC, no reference counting.

See `examples/oop.esh`.

## Memory

Memory is **automatic by default** and **manual on request**. There is no
garbage collector and none is planned.

**Automatic.** `List<T>` and `Box<T>` free their storage when their owner
leaves scope, on every path including `return`, `break`, and `continue`.
They cannot be copied: `move value` transfers ownership, and the old binding
is unusable afterwards. Passing an owned value to a function moves it, and
`return value` moves an owned local out of its function (also inside `if`
and loops).

```esh
let mut count = Box(10)        # one heap value, freed automatically
count.set(count.get() + 5)
let other = move count         # count can no longer be used
```

Moves work inside `if`, `match`, and loops. After branches rejoin, a value
moved on every path is gone, and one moved on only some paths "may have been
moved": using it is an error, and it is freed at the end of its block only if
it was not moved (a hidden drop flag decides at run time). Inside a loop, a
value from outside the loop may only be moved on a path that leaves the loop
(`break` or `return`); otherwise the next iteration could use it again.

```esh
let items = List<i64>()
if done { archive(move items) }     # items is freed here only if not archived
for i in 0..10 {
    if i == 3 { archive(move other); break }   # fine: the loop ends
}
```

**Lists of owned values.** A list can hold owned values: `List<String>`,
`List<List<i64>>`, `List<Box<T>>`, structs that own memory, `Option<String>`.
The list owns its elements and frees each one when it is dropped or cleared,
or when an element is replaced. Elements are used in place and never copied
out:

```esh
let mut names = List<String>()
names.add(String.from("ada"))         # add takes ownership (move a variable in)
names[0].push(" lovelace")            # call methods on an element in place
print(names[0].as_str())
names[0] = String.from("grace")       # the old element is freed
let last = names.pop()                # take one out: now you own it
let first = names.remove(0)           # also insert(i, value) and swap(i, j)
```

`list.get(i)` works only for copyable elements, and `move list[i]` is an error.
To take an element out, use `pop()` or `remove(i)`; on their own as a
statement, they free the element. A view into an element (`names[0].as_str()`)
borrows the whole list: adding, removing, replacing, or clearing while the view
is still used is an error. Owned struct fields can be replaced the same way
(`self.items = List<i64>()`), and the old value is freed.

**Looping and list methods.** `for x in items` walks a list, an array, or the
bytes of a `str`, copying each element (for owned elements, loop over
`0..items.len()` and use `items[i]` in place). An element of a list of lists
works too: `for x in rows[i]` walks that row in place. Changing the list
inside the loop is safe: every access is bounds checked. Where a function
takes `&List<T>` of copyable items, a literal can be passed directly:
`join(["a", "b"], ", ")`. Where an owned `List<T>` is expected (a typed
`let`, an argument, a field, a return value, the default after `??`),
`[a, b]` builds a new list and `[]` an empty one; owned items are moved in:
`let names: List<String> = [move first, String.from("b")]`,
`let values = maybe_values() ?? []`. Built-in methods for every list:
`is_empty`, `reverse`, `truncate(n)`; for copyable elements: `first`, `last`
(Options), `copy`, `extend(&other)`, `fill(value)`; with `==`: `contains`,
`index_of` (Option), `count`, `dedup` (drops repeats next to each other); for
numbers and `str`: `sort` (stable merge sort), `sort_desc`, `is_sorted`, `min`,
`max`, and `binary_search` (on a sorted list); for numbers: `sum` (overflow
checked).

```esh
let mut scores = List<i64>()
for s in [70, 95, 82, 95] { scores.add(s) }
scores.sort()                     # 70 82 95 95
scores.dedup()                    # 70 82 95
print(scores.max() ?? 0)          # 95
print(scores.binary_search(82).is_some())
```

**Owning structs and `drop()`.** A struct that contains a `List`, `Box`, or
another owning struct is itself owning: it moves instead of copying and its
fields are freed when it goes away. A struct can also define a destructor:

```esh
struct Buffer {
    data: Ptr<u8>
    size: i64
    static func new(size: i64) -> Buffer { unsafe { return Buffer(data: alloc<u8>(size), size: size) } }
    mut func drop() { unsafe { free(self.data) } }     # runs automatically
}
```

`drop()` runs exactly once, when the owner leaves scope (or inside the
function the value was moved into), followed by the drops of owned fields in
reverse declaration order. It cannot be called by hand. This is RAII: manual
memory wrapped in a type gets automatic cleanup, still with no GC.
`std.collections.Queue` and `HashMap` are written exactly this way.

`panic("message")` stops the program with a runtime error (calls
`esh_panic` in freestanding builds).

**Borrows.** `&value` lends a list, struct, or array to a function without
copying or moving it. Borrows are read-only, can only be passed as arguments,
and cannot be stored or returned, so they can never outlive the value.

**Views and lifetimes.** A `str` taken from an owned value (`text.as_str()`)
points into that value's memory, and so does anything holding such a `str`: a
struct field, a `List<str>`, a `Box`. The compiler checks views the way Rust
checks references, with non-lexical lifetimes:

- a view must not be used after its owner is dropped, so it cannot outlive the
  block the owner lives in, be returned from the function that owns it, or be
  stored in `self` from a local;
- the owner cannot be moved or changed (a `mut` method, a list setter, an
  assignment to it or its fields) while a view of it is still used later,
  because growing a `String` can move its bytes;
- a call cannot change a value that one of its own arguments borrows
  (`s.push(s.as_str())`).

A view only lives until its last use, and across loop iterations when it is
used in the next one. Different fields are tracked separately, so reading
`self.a` while changing `self.b` is fine. A function that returns a view is
assumed to borrow from its arguments and its receiver (Rust's lifetime
elision); string literals borrow nothing. Raw pointers (`Ptr`) are not
tracked: `unsafe` code is trusted to keep its promises.

```esh
let mut s = String.from("hi")
let v = s.as_str()
s.push("!")       # error: cannot change 's' while it is borrowed: 'v' borrows it
print(v)          # ...and is still used here
```

**Option and Result.** `Option<T>` is a value that may be absent; `Result<T, E>`
is a value or an error. There is no null and no sentinel value to forget.

```esh
func find(values: &List<i64>, wanted: i64) -> Option<i64> {
    for i in 0..values.len() {
        if values.get(i) == wanted { return Some(i) }
    }
    return None
}

func parse_digit(c: i64) -> Result<i64, str> {
    if c >= 48 && c <= 57 { return Ok(c - 48) }
    return Err("not a digit")
}

func sum_digits(text: str) -> Result<i64, str> {
    let mut total = 0
    for i in 0..text.len() {
        total = total + parse_digit(text.byte_at(i))?   # returns the Err early
    }
    return Ok(total)
}

match find(&values, 20) {
    Some(index) => { print(index) }
    None => { print("missing") }
}
```

`Some(x)` infers its type; `None`, `Ok(v)` and `Err(e)` take it from context
(an annotation, a parameter, or the return type). Methods: `is_some`/`is_none`,
`is_ok`/`is_err`, `unwrap`, `expect(msg)`, `unwrap_or(default)`, and
`unwrap_err`; `unwrap` and `expect` stop the program with a runtime error on
`None`/`Err`. `match` must cover both cases and binds the payload.
`value?` unwraps, or returns `None` (in a function returning an Option) or the
`Err` (in a function returning a Result with the same error type), dropping
everything in scope first. A payload can be owned (`Option<String>`); then the
Option is owned too, and `unwrap`, `expect`, `match`, and `?` move it.

`value ?? default` gives the payload, or the default, which is only evaluated
when needed (`unwrap_or` does the same). `if let` and `while let` match one
case:

```esh
let port = parse_port(text) ?? 8080
if let Some(at) = text.find(":") { print(at) } else { print("no port") }
while let Some(job) = queue.next() { run(job) }
```

More methods: `take()` moves an Option out of a variable or field and leaves
`None` (use it to match on an owned field: `match self.cache.take() { ... }`);
`replace(value)` stores `Some(value)` and returns the old Option; `ok()` and
`err()` turn a Result into an Option; `option.ok_or(error)` turns an Option into
a Result. Options and Results compare with `==` when their parts do
(`slot == None`, `result == Ok(3)`). Each Option or Result expression is
evaluated exactly once, and a discarded owned `Err` is freed.

**Manual (`unsafe`).** `Ptr<T>` is a raw pointer that ESH never frees for you:

```esh
struct Node { value: i64; next: Ptr<Node> }

unsafe {
    let node = alloc<Node>(1)                  # zeroed, count >= 1
    node[0] = Node(value: 1, next: null<Node>())
    print(node[0].value)
    free(node)
}
```

| Operation | Needs `unsafe` | Meaning |
|---|---|---|
| `alloc<T>(count)` / `realloc(p, count)` / `free(p)` | yes | heap memory |
| `p[i]`, `p[i] = v`, `p.get(i)`, `p.set(i, v)` | yes | element access (traps on null) |
| `p.read_volatile(i)` / `p.write_volatile(i, v)` | yes | MMIO-safe access |
| `p.offset(n)` | yes | pointer arithmetic |
| `from_address<T>(addr)` | yes | pointer from an integer address |
| calling an `extern func`, `asm("...")` | yes | FFI and inline assembly |
| `null<T>()`, `p.is_null()`, `p.address()`, `p == q` | no | inspection |

Inside `unsafe`, indexes are not bounds-checked and use-after-free, double
free, and leaks are not detected.

## Systems and kernel programming

- `extern func sqrt(x: f64) -> f64` declares a C function; `extern "sqrt" func
  c_sqrt(...)` binds a different ESH name to the C symbol. Parameters and
  results are numbers, bool, `str`, or `Ptr<T>`. C sees a `str` as a
  NUL-terminated `const char *`: each `str` argument is copied into a
  terminated buffer for the call (so slices are safe to pass) and freed after
  it, and a returned C string becomes a `str` view of it.
- `export func name()` gives a function an unmangled C symbol so C, assembly,
  or a linker script can call it. Other functions are private to the object.
  A `str` parameter of an exported function is a `const char *` in C;
  exported functions cannot return `str`.
- `--freestanding` emits C that uses only `<stdint.h>`, `<stdbool.h>`, and
  `<stddef.h>`, has no `main`, and builds with `-ffreestanding -nostdlib -c`.
  `print` and `File` are unavailable. Runtime checks call
  `esh_panic(message: str)`, which you can `export` from ESH. Heap features
  (`List`, `Box`, `alloc`) call `esh_alloc_bytes(size: usize) -> Ptr<u8>`,
  `esh_realloc_bytes(p: Ptr<u8>, size: usize) -> Ptr<u8>`, and
  `esh_free_bytes(p: Ptr<u8>)`, which you provide (in ESH or C).
- The C compiler may still emit calls to `memcpy`/`memset` for large struct
  copies; kernels normally provide these.

See `examples/kernel/kernel.esh` (VGA text output, `hlt` loop).

## User interfaces (`std.ui`)

`std.ui` is an immediate-mode GUI toolkit written in ESH. Widgets are plain
method calls made every frame; they draw into a `Canvas` (a 32-bit ARGB pixel
buffer) and return what the user did. There is no retained widget tree and no
per-frame allocation.

```esh
import std.ui.*
import std.ui.window.Window

func main() {
    let mut window = Window.open("Demo", 480, 360)
    let mut ui = Ui.new(480, 360)
    let mut clicks = 0
    let mut volume = 40.0
    while window.poll() {
        ui.begin(window.input())
        ui.panel("Settings", 12, 12, 456, 336)
        ui.value("Clicks:", clicks)
        if ui.button("Click me") { clicks = clicks + 1 }
        volume = ui.slider("Volume", volume, 0.0, 100.0)
        ui.progress(volume / 100.0)
        window.present(&ui.canvas)
        window.wait(16)
    }
}
```

- Widgets: `panel`, `label`, `muted`, `value`, `button`, `checkbox`,
  `slider`, `progress`, `separator`, `space`. Themes: `Theme.dark()`,
  `Theme.light()`, or your own `Theme(...)`.
- Drawing: `Canvas.clear`, `pixel`, `fill_rect`, `rect`, `line`,
  `fill_circle`, `text`, `number`, with the built-in 5×7 `Font`.
- **Backends are separate.** `std.ui` needs only memory, so it works in a
  freestanding kernel: wrap a linear framebuffer with
  `Canvas.wrap(pixels, width, height)` and feed `Input` from your drivers.
  `std.ui.window` shows a canvas in a desktop window through SDL2 (Wayland,
  X11, Windows, macOS); `std.ui.image` saves screenshots.
- Tests can drive widgets directly: `ui.begin(Input.click(x, y))`.
- Not yet: text input fields, scrolling, multiple windows, TrueType fonts,
  native platform widgets.

See `examples/ui/demo.esh` (interactive) and `examples/ui/screenshot.esh`.

## Strings

A `str` is an immutable view of UTF-8 bytes that carries its length (a pointer
and a length, like Rust's `&str`); string literals use JSON-style escapes, and
NUL and surrogates are rejected. `len()` is the byte length and takes constant
time; `text[i]` / `byte_at(i)` return a byte as `i64` (checked).
`slice(start, end)` is a view of part of the same bytes: no copy, bounds
checked, and borrow checked like any other view. `find(needle)` returns an
`Option<i64>`. `==`, `slice_eq`, `starts_with`, `ends_with`, `contains`, and
`find` never allocate.

```esh
let text = "hello brave new world"
let word = text.slice(6, 11)              # "brave", no copy
match text.find("new") {
    Some(at) => { print(at) }             # 12
    None => { print("missing") }
}
```

`text.as_ptr()` gives the bytes as a `Ptr<u8>`. Inside `unsafe`,
`pointer.as_str(length)` turns bytes back into a `str` view that is only valid
while the bytes are (`pointer.as_str()` without a length reads up to a NUL). `std.text.String` is built on these:

```esh
import std.text.*

let mut line = String.from("total: ")
line.push_f64(19.5, 2)
print(line.as_str())                      # total: 19.50
let name = field("ada,36,london", ",", 0) # String "ada"
print(parse_i64_or("36", 0) + 1)          # 37
```

## Testing

Write tests next to the code they test. `esh test` builds every `test` block of
the project (in `src/` and `tests/*.esh`) into one runner per file and reports
each test; other programs never include them.

```esh
func pages(rows: i64) -> i64 { return (rows + 24) / 25 }

test "a partial page counts" {
    assert pages(26) == 2
    assert pages(0) == 0, "no rows, no pages"
}
```

`assert condition` stops with `assertion failed:` and the condition's source.
For a comparison it also shows both sides:
`assertion failed: pages(26) == 2 (left: 1, right: 2)`. An optional second
argument adds a message. `assert` works in every program, not only tests. In a
test, a failed `assert`, a `panic`, or a failed runtime check (bounds,
overflow, `unwrap` on `None`) fails that test and the runner moves on.

**Property tests.** `cases N` runs a test N times with inputs chosen through
`std.testing`. When a case fails, the runner shrinks the input to the smallest
one that still fails and runs it again so its output is shown:

```esh
import std.testing.*

test "every row fits on a page" cases 200 {
    let rows = any_int(0, 1000)
    print(rows)
    assert pages(rows) * 25 >= rows
}
```

`std.testing` offers `any_int(lo, hi)`, `any_i64()` (often 0, ±1, or an
extreme), `any_bool()`, `any_byte()`, `any_index(length)`, `any_f64(lo, hi)`,
`any_ints(max_length, lo, hi)`, `any_text(max_length)`, and
`any_text_from(alphabet, max_length)`. Inputs shrink toward the low end of
their range, lists toward empty. Runs are repeatable: the same tests make the
same choices; set `ESH_TEST_SEED` to explore other inputs.

## Services

A service is a replaceable implementation of an interface, reached without
passing it through every call: the clock, the file system, a random source.

```esh
service clock: Clock default SystemClock     # SystemClock has no fields

func elapsed(start: i64) -> i64 uses clock { # says what it reaches for
    return clock.now_ns() - start
}

test "elapsed" {
    let fake = FixedClock(at_ns: 500)
    with clock = &fake {                     # until the end of the block
        assert elapsed(100) == 400
    }
}
```

- A function names the services it uses (`uses clock, files`), and so does
  every caller, unless the call sits inside `with clock = ...`. `main` and
  tests may use any service. The compiler reports a missing `uses`.
- `with` borrows the provider for the whole block and restores the previous
  one on every way out (`return`, `break`, `continue`, `?`, a failed test).
- Methods that implement an interface cannot use services: callers through
  the interface could not see it.
- Each test starts with the default providers.

## Compiler structure

`src/` holds the compiler: `lexer.rs`, `parser.rs` (into `ast.rs`), `loader.rs`
(packages and imports), `compiler.rs` (types and expressions), `codegen.rs`
(statements, declarations and C assembly), and the C runtime in `src/runtime/`.
`src/cli/` is the `esh` command. Declarations are collected across all packages
before bodies are checked, so declaration order never matters. Generated C
uses mangled names (`esh_f_3std4math4sqrt`) so packages cannot collide, and
checked helpers instead of C undefined behaviour.

Limits: expressions cannot span lines outside brackets, the parser stops at
the first error, and `isize`/`usize` literal ranges assume a 64-bit target.

## Not implemented yet

Generic interfaces and generic methods, closures, owned dynamic objects
(`Box<Interface>`), generic enums with payloads (beyond Option and Result),
`mut` interface methods, `defer`, `unsafe func`, slices, collections of owning values, explicit lifetime
annotations, allocation effects (`!alloc`), threads/atomics, formatter, LSP, and a package manager.

## Path to writing the compiler in ESH

1. **Stage zero (this):** Rust → checked C11 → native executable.
   `examples/lexer_tokens.esh` already lexes a real file into typed tokens.
2. **Bootstrap runtime:** byte buffers, growable collections of owned values,
   file output, process invocation.
3. **Stage one:** port lexer, parser, and diagnostics to ESH component by
   component, checking both implementations against the same test corpus.
4. **Self-hosting:** compile the ESH compiler with stage zero, then with
   itself; require identical generated C.
5. **Beyond:** a native backend can replace C without replacing the front end.
