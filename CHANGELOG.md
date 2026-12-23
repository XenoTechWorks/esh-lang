# Changelog

## Unreleased

**Toolchain**
- `test "name" { ... }` blocks next to the code, `assert` with both sides of
  a failed comparison, and property tests (`cases N` with `std.testing` inputs)
  that shrink a failure to the smallest input; a failing check in one test no
  longer stops the others
- Nothing is redone when nothing changed: `esh check` answers from a cache of
  the files it read, builds skip the C compiler for unchanged C, and `esh test`
  reuses the report of unchanged passing tests (`--no-cache` to rerun)
- The compiler and the `esh` command are now written in Rust (standard
  library only) instead of Python, and ship as a single `esh` binary that the
  launcher builds with cargo on first use and after `esh update`. Checking and
  translating code is about 7x faster.
- `esh build` and `esh run` accept `--cc`, `-I`/`--path` and `--cflag`; `esh run`
  accepts `-o` for single files and passes arguments after `--` to the program
- Tests run with `cargo test` and `sh tests/installer.sh`
- `esh build <folder>` and `esh run <folder>` build or run a project by path
- New build output: header with version, location, profile and timestamp;
  build time; `esh run` shows the launch command and exit status
- `esh` with no command shows a welcome guide
- `install.sh` adds `esh` to PATH for Bash, Zsh, Fish and POSIX shells

**Language**
- `str` carries its length (pointer + length, like Rust's `&str`): `len()` is
  constant time, `text.slice(start, end)` makes a bounds-checked, borrow-checked
  view without copying, and `text.find(needle)` returns an `Option<i64>`.
  `extern` C functions still receive NUL-terminated strings (slices are copied
  for the call); `String.as_str()` no longer scans for the end
- Lists of owned values (`List<String>`, `List<List<i64>>`, lists of owning
  structs): elements are used in place (`names[0].push("x")`), replaced with
  `names[i] = value` (the old one is freed), taken out with `pop`/`remove`,
  and freed with the list; views into an element are borrow checked
- New list methods for every list: `remove(i)`, `insert(i, value)`, `swap(i, j)`
- Owned struct fields can be replaced (`self.items = List<i64>()`); the old
  value is freed
- `Option<T>` and `Result<T, E>`: `Some`, `None`, `Ok`, `Err`; `match` arms that
  bind the payload; `unwrap`, `expect`, `unwrap_or`, `is_some` and friends; and
  `?` for early return. Owned payloads are freed and moved correctly
- `??` (a default, evaluated only when needed), `if let` and `while let`,
  `take()`, `replace()`, `ok()`, `err()`, `ok_or()`, and `==` on Options and
  Results; `unwrap_or` accepts owned defaults
- Fixed: `f().unwrap()`, `match f()` and `f()?` evaluated `f()` twice
- Services: `service clock: Clock default SystemClock` declares a replaceable
  implementation of an interface; functions that use one say so (`func f()
  uses clock`), and `with clock = &fake { ... }` swaps it for a block (restored
  on every way out; the provider stays borrowed). Tests swap services to stop
  time or fake files without passing them through every call
- Methods can be called on owned results directly (`make().len()`,
  `date.iso().as_str()`): the value is kept until the end of the block, and
  views into it are borrow checked like any local
- `for x in items` over lists, arrays and the bytes of a `str`
- New list methods: `sort`, `sort_desc`, `is_sorted`, `binary_search`, `min`,
  `max`, `sum`, `contains`, `index_of`, `count`, `dedup`, `reverse`,
  `truncate`, `first`, `last`, `copy`, `extend`, `fill`, `is_empty`
- Owned variables can be given a new value (`line = String.new()`), also
  after they were moved; the old value is freed if it is still there
- `&make()` borrows an owned result (kept until the end of the block)
- `<`, `<=`, `>`, `>=` compare `str` values byte by byte
- `x.to_bits()` and `bits.bits_to_f64()` (and f32/u32) reinterpret float
  bits; `rotate_left` and `rotate_right` on unsigned integers
- Fixed: `f().is_some()` on an owned Option or Result leaked the value
- Structs may have no fields
- Methods of a generic type are compiled only when called, so `Holder<String>`
  works even if one of its methods would copy a T
- `move` works inside `if`, `match`, and loops: values moved on some paths are
  tracked as "may have been moved" and freed through drop flags; a loop may
  only move an outside value on a path that leaves the loop
- Borrow checking for views, like Rust's lifetimes: a `str` taken from an
  owned value (and any struct, list or Box holding one) cannot outlive its owner
  or be used after the owner is moved or changed; checked per field, with
  non-lexical lifetimes
- `return name` moves an owned local out of a function, including inside
  control flow
- `str.as_ptr()` and, inside `unsafe`, `Ptr<u8>.as_str()`

**Standard library**
- New packages: `std.regex` (linear-time regular expressions), `std.bigint`
  (arbitrary-precision integers), `std.geometry` (vectors, shapes,
  transforms, convex hull), `std.graph` (searches, shortest paths,
  topological order, spanning trees, union-find), `std.bytes` (binary
  readers and writers), `std.args` (command-line parsing with help text),
  `std.semver`, `std.uuid`, `std.ini`, `std.compress` (DEFLATE, gzip, zlib),
  `std.url`, `std.diff`, `std.matrix`, `std.template`, `std.table`, and
  `std.color`; `LruCache` in `std.collections`; `read_bytes` and
  `write_bytes` in `std.fs`; SHA-1, SHA-512, MD5, HMAC and PBKDF2 in
  `std.hash`; `JsonDoc` (a JSON tree) in `std.json`; `std.toml`
- New packages: `std.http` (HTTP/1.1 messages), `std.markdown` (CommonMark to
  HTML), `std.fuzzy` (edit distances, fuzzy finding), `std.stats`
- `std.glob` (file globs and fnmatch); BLAKE2b, SHA-3 and SHAKE in `std.hash`;
  base32, base32hex, base58 and Z85 in `std.encoding`
- `std.compress` gains Zstandard: `zstd_decompress` (any level, several
  frames, checksums, a size limit) and `zstd_compress` (hash chains, lazy
  matching, repeat offsets, Huffman literals, fitted tables: smaller output
  than `zstd -3` on source code)
- A `[a, b]` literal builds a new list where an owned `List<T>` is expected,
  and `[]` is an empty list
- New package `std.cbor` (RFC 8949: writer, checking pull reader, diagnostic
  notation, JsonDoc conversion); `std.text` gains `format_shortest` and
  `format_js`
- Fixed: shortest float text (std.json, std.text) sometimes used 17 digits
  next to powers of two where 16 read back exactly; base64 of bytes that
  contain 0, and `hex_decode_text`/`base64_decode_text` of such bytes,
  panicked (the encoders now work on bytes; the text decoders give None)
- New package `std.qr` (QR code generator); `std.compress` gains LZ4 frames
  and blocks; `std.hash` gains XXH32 and XXH64
- A `[..]` (or `&[..]`) literal can be passed where a `&List<T>` of copyable items is
  expected, and `for x in rows[i]` walks a list element in place
- New packages `std.frame` (query CSV-backed tables) and `std.jobs` (job
  dependency planning); `std.table` aligns by display width
- Constant arrays: `const TABLE: [i64; N] = [...]` is a read-only lookup table
  stored once as static data
- New packages `std.unicode` (terminal widths, Unicode case mapping, letters;
  tables generated from the C library by `tools/unicode_tables.cpp`) and
  `std.dotenv`; `std.text` gains case conversion, `slugify` and `ascii_fold`
- New packages `std.yaml` (YAML configuration into `JsonDoc`), `std.decimal`
  (exact decimal arithmetic with rounding modes) and `std.ratelimit` (token
  bucket, sliding window, backoff, circuit breaker)
- `JsonDoc.make_null`, `make_string`, `make_int`, `make_float`, `make_bool`,
  `make_object` and `make_array` change a node (the root too) in place
- New packages `std.search` (BM25 full-text index with highlighting) and
  `std.geo` (great-circle distances, bearings, geohashes)
- `std.collections`: `Trie` and `IntervalSet`
- New package `std.image`: PNG encoder and decoder (all color types and bit
  depths, CRC-checked), PPM and BMP, and simple drawing
- `std.math`: `Complex`, `fft`/`ifft` for any length (radix-2 and Bluestein),
  `convolve`, `power_spectrum`; `Rational` exact fractions with
  `approximate`, `to_decimal` (repeating digits), `parse_rational`
- New packages: `std.xml`, `std.cron`, `std.sketch` (Bloom filter, HyperLogLog,
  count-min), `std.shell` (word splitting and quoting)
- `&value` now works for any copyable value, not only names and calls:
  `area(&Rect(w: 2, h: 3))`
- Fixed: calling a method on a copyable list element (`points[i].len()`)
  produced C that did not compile
- Fixed: `parse_f64_or` (and so JSON, CSV and TOML numbers) is now
  correctly rounded; before, values like 3.14 could come back one bit off
- `std.collections`: `HashMap` gains `get` (an Option), `remove`, `take`,
  `add` (for counting), `keys`, `values`, `clear`, `with_capacity`; new
  `HashSet`, `Heap` (priority queue), `Deque`, and `BitSet`
- New packages: `std.random` (xoshiro256**: ranges, floats, gaussian,
  permutations, weighted choice), `std.hash` (FNV-1a, CRC-32, Adler-32,
  SHA-256), `std.encoding` (hex, base64, URL encoding), `std.json` (writer and
  streaming reader), `std.csv` (RFC 4180 reading and writing)
- `std.text`: `split`, `words`, `lines`, `before`/`after`, `trim_view` and
  friends return views without copying; `join`, `wrap`, `format_thousands`,
  `format_bytes`
- `std.math`: inverse and hyperbolic trigonometry, `log2`, `hypot`, integer
  number theory (`gcd`, `isqrt`, `mod_pow`, `is_prime`, `binomial`, floor
  division), and statistics (`mean`, `median`, `percentile`, `std_dev`)
- `std.time`: the current time through the replaceable `clock` service
  (`SystemClock`, `FixedClock` for tests), monotonic timing and sleeping,
  `Date` and `DateTime` (UTC calendar math, weekdays, adding days and months,
  ISO 8601 formatting and parsing), and `format_duration`
- `std.text.String`: owned growable UTF-8 string with number formatting
  (decimal, hex, binary, fixed-point floats), editing, search, replace,
  trim, padding, splitting into fields and lines, and parsing
- `std.text` `str` helpers: `find`, `rfind`, `count`, `replace`, `substring`,
  `field`, `word`, `line`, `parse_i64_or`, `parse_f64_or`, `parse_hex_or`,
  UTF-8 decoding and validation
- `std.io`: stdin reading (`read_line`, `prompt`, buffered `Stdin`),
  `write_line`/`write_i64`/`write_f64`; output now flushes `print` first so
  the two stay in order
- `std.env` (new): command-line arguments and options, environment
  variables, OS detection, home and temp directories
- `std.fs`: `InputFile`, `read_text`, `write_text`, `append_text`, `exists`,
  `file_size`, `remove`, `rename`, `copy_file`; `OutputFile.append`
- `std.path` (new): join, parent, file name, stem, extension, normalize
- `std.process`: `run`, `capture`, `output_of`, `shell_quote`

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
