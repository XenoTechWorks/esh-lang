//! Compiler tests: rejected programs, native programs and their output, and
//! the `esh` stage-zero commands. Native tests need a C compiler (`cc`).

mod common;

use common::*;
use esh::compile_source;

/// (source, expected message fragment) for programs the compiler must reject.
const REJECTIONS: &[(&str, &str)] = &[
    ("func main() { let n = 1; n = 2 }", "immutable"),
    ("func main() { let n: bool = 1 }", "expected bool"),
    ("func main() { print(missing) }", "unknown variable"),
    ("func main() { absent() }", "unknown function"),
    ("func main() { if 1 {} }", "expected bool"),
    ("func main() { while \"yes\" {} }", "expected bool"),
    ("func main() { let x = true + false }", "expected i64"),
    ("func main() { print(1 == true) }", "expected i64"),
    ("func main() { print() }", "exactly one"),
    ("func main() { let x = print(1) }", "only valid as a statement"),
    ("func main() { let x = 1; let x = 2 }", "duplicate"),
    ("func main() {} func main() {}", "duplicate"),
    ("func print() {} func main() {}", "reserved function"),
    ("func f(x: i64, x: i64) {} func main() {}", "duplicate"),
    ("func f(x: void) {} func main() {}", "unsupported type"),
    ("func main(x: i64) {}", "main must"),
    ("func main() -> i64 { return 1 }", "main must"),
    ("func f() {}", "requires func main"),
    ("func main() { return 1 }", "expected void"),
    ("func f() {} func main() { return f() }", "void return"),
    ("func f() -> i64 { if true { return 1 } } func main() {}", "every path"),
    ("func f(x: i64) {} func main() { f() }", "expects 1"),
    ("func f(x: i64) {} func main() { f(true) }", "expected i64"),
    ("func main() { if true { let x = 1 }; print(x) }", "expected expression"),
    ("func main() { if true { let x = 1 } print(x) }", "unknown variable"),
    ("func main() { return; print(1) }", "unreachable"),
    ("func main() { print(9223372036854775808) }", "exceeds i64"),
    ("func main() { let p = alloc<i64>(1) }", "requires an unsafe block"),
    ("func main() { let p = null<i64>(); free(p) }", "requires an unsafe block"),
    ("func main() { let p = null<i64>(); print(p.get(0)) }", "requires an unsafe block"),
    ("func main() { let p = null<i64>(); p.set(0, 1) }", "requires an unsafe block"),
    ("func main() { let b = Box(1); unsafe { free(b) } }", "freed automatically"),
    ("func main() { let b = Box(1); b.set(2) }", "mutable Box"),
    ("func main() { let b = Box(1); let c = move b; print(b.get()) }", "already moved"),
    ("func main() { let b = Box(1); let c = b }", "cannot be copied"),
    ("func main() { Box(1) }", "must be stored"),
    ("func main() { let b = Box(List<i64>()) }", "unsupported Box element"),
    ("func main() { unsafe { let p = alloc<Box<i64>>(1) } }", "unsupported Ptr element"),
    ("func main() { unsafe { let p = alloc<i64>(true) } }", "expected i64"),
    ("func free() {} func main() {}", "reserved function"),
    ("struct Ptr { x: i64 } func main() {}", "reserved struct"),
    ("func main() { print(\"bad\\q\") }", "invalid string escape"),
    ("func main() { let p = \"x\".as_ptr(); print(p.as_str()) }", "requires an unsafe block"),
    ("func main() { unsafe { let p = alloc<i64>(1); print(p.as_str()) } }", "no method"),
    ("func f() -> List<i64> { let l = List<i64>(); let m = move l; return l } func main() {}", "already moved"),
    // Object-oriented rules.
    ("struct A { priv x: i64 } func main() { let a = A(x: 1) }", "private fields"),
    ("struct A { x: i64; priv func f() -> i64 { return 1 } } func main() { let a = A(x: 1); print(a.f()) }", "is private"),
    ("struct A { x: i64; mut func bump() { self.x = self.x + 1 } } func main() { let a = A(x: 1); a.bump() }", "mutable receiver"),
    ("struct A { x: i64; func bump() { self.x = 2 } } func main() {}", "self is read-only"),
    ("struct A { x: i64; static func make() -> A { return A(x: 1) } } func main() { let a = A(x: 1); let b = a.make() }", "static method"),
    ("struct A { x: i64; func get() -> i64 { return self.x } } func main() { let n = A.get() }", "instance method"),
    ("interface I { func f() -> i64 } struct A : I { x: i64 } func main() {}", "does not implement"),
    ("interface I { func f() -> i64 } struct A : I { x: i64; func f() -> bool { return true } } func main() {}", "does not match"),
    ("interface I { func f() -> i64 } struct A { x: i64 } func use(i: &I) {} func main() { let a = A(x: 1); use(&a) }", "does not implement"),
    ("interface I { func f() -> i64 } func main() { let x: I = 1 }", "through a borrow"),
    ("struct A { b: B } struct B { a: A } func main() {}", "contains itself by value"),
    // Data-oriented rules.
    ("func main() { let x: u8 = 256 }", "exceeds u8 range"),
    ("func main() { let x: u8 = -1 }", "exceeds u8 range"),
    ("func main() { let a: u8 = 1; let b: i32 = 2; print(a + b) }", "expected u8"),
    ("func main() { let x: u32 = 1; print(-x) }", "cannot negate unsigned"),
    ("func main() { print(1.5 & 2.5) }", "bitwise operators require integers"),
    ("func main() { let a = [1, 2, 3]; a[0] = 5 }", "immutable"),
    ("func main() { let a = [1, true] }", "expected i64"),
    ("func main() { let a: [i64; 0] = [1] }", "array length must be positive"),
    ("func main() { for i in 0..true {} }", "expected i64"),
    ("func main() { break }", "outside of a loop"),
    ("func main() { let n = 5; print(n.to_i64()) }", "has no method"),
    // Kernel / FFI rules.
    ("extern func c_abs(x: i32) -> i32\nfunc main() { print(c_abs(1)) }", "requires an unsafe block"),
    ("func main() { asm(\"hlt\") }", "requires an unsafe block"),
    ("func main() { let p = from_address<u8>(4096) }", "requires an unsafe block"),
    ("export func main() {}", "cannot be exported"),
    ("const X: i64 = 1 + 2\nfunc main() {}", "must be literals"),
    // Generics, owned structs, drop().
    ("func id<T>(x: T) -> T { return x } func main() { let s = List<i64>(); let t = id(s) }", "cannot be copied"),
    ("func pick<T>(a: T, b: T) -> T { return a } func main() { print(pick(1, true)) }", "expected bool, found i64"),
    ("func make<T>() -> i64 { return 1 } func main() { print(make()) }", "cannot infer type parameter T"),
    ("func big<T: Number>(a: T) -> T { return a } func main() { print(big(\"x\")) }", "does not satisfy T: Number"),
    ("interface I { func f() -> i64 } func use<T: I>(x: &T) {} struct A { x: i64 } func main() { let a = A(x: 1); use(&a) }", "does not satisfy"),
    ("struct Box2<T> { v: T } func main() { let b: Box2 = Box2<i64>(v: 1) }", "needs type arguments"),
    ("struct P<A, B> { a: A; b: B } func main() { let p: P<i64> = P<i64, i64>(a: 1, b: 2) }", "expects 2 type arguments"),
    ("func f(x: i64) -> i64 { return x } func main() { print(f<i64>(1)) }", "is not generic"),
    ("struct S { x: i64; func g<T>(v: T) {} } func main() {}", "generic methods are not supported"),
    ("struct R { v: List<i64>; mut func drop() {} } func main() { let r = R(v: List<i64>()); let c = r }", "cannot be copied"),
    ("struct R { v: List<i64> } func main() { let mut r = R(v: List<i64>()); r.drop() }", "has no method"),
    ("struct R { x: i64; mut func drop() {} } func main() { let mut r = R(x: 1); r.drop() }", "runs automatically"),
    ("struct R { x: i64; func drop() {} } func main() {}", "mut func drop"),
    ("struct R { v: List<i64> } func main() { let r = R(v: List<i64>()); let v = r.v }", "cannot be copied out"),
    ("struct R { v: List<i64> } func make() -> R { return R(v: List<i64>()) } func main() { print(make().v.len()) }", "must be stored"),
    ("func main() { panic(1) }", "expected str"),
    // Packages.
    ("import std.math.missing\nfunc main() {}", "has no declaration"),
    ("package app\nimport std.math.*\nfunc main() { print(sqrt(4)) }", "expected f64"),
    ("func main() { print(\"\\u0000\") }", "NUL"),
    ("func main() { print(\"\\ud800\") }", "surrogate"),
    ("func main() { print(\"unterminated) }", "unterminated string"),
    ("func main() { print(f\"hello {missing}\") }", "unknown variable"),
    ("func main() { print(f\"hello {}\") }", "cannot be empty"),
    ("func main() {", "closing brace"),
    ("import std.nothing.*\nfunc main() {}", "unknown package"),
    ("func main() { let x: i128 = 1 }", "unsupported type"),
    ("func main() { print(1.len()) }", "type i64 has no method"),
    ("func main() { print(\"a\".missing()) }", "type str has no method"),
    ("func main() { print(\"a\".len(1)) }", "len expects 0"),
    ("func main() { print(\"a\".byte_at()) }", "byte_at expects 1"),
    ("func main() { print(\"a\".contains()) }", "contains expects 1"),
    ("func main() { print(\"a\".starts_with(1)) }", "expected str"),
    ("func main() { print(1.to_i64()) }", "type i64 has no method"),
    ("func main() { print(\"a\".byte_at(true)) }", "expected i64"),
    ("func main() { print(\"abc\".slice_eq(0, 1)) }", "slice_eq expects 3"),
    ("func main() { print(\"abc\".slice_eq(true, 1, \"a\")) }", "expected i64"),
    ("func main() { let bytes = File.read_bytes() }", "read_bytes expects 1"),
    ("func main() { let bytes = File.read_bytes(1) }", "expected str"),
    ("func main() { let bytes = File.missing(\"x\") }", "File has no method"),
    ("func main() { let File = 1 }", "reserved name"),
    ("func main() { let values = List<&List<i64>>() }", "unsupported list element"),
    ("func main() { let values = List<void>() }", "unsupported list element"),
    ("func main() { let values = List<Missing>() }", "unsupported list element"),
    ("func main() { let values = List<i64>(); print(values.add(1)) }", "requires a mutable list"),
    ("func main() { let mut values = List<i64>(); values.missing() }", "has no method"),
    ("func main() { let mut values = List<i64>(); values.add() }", "add expects 1"),
    ("func main() { let mut values = List<i64>(); values.add(true) }", "expected i64"),
    ("func main() { let values = List<i64>(); print(values.slice_eq(0, 1)) }", "slice_eq expects 3"),
    ("func main() { let values = List<bool>(); print(values.slice_eq(0, 1, \"x\")) }", "has no method"),
    ("func main() { let first = List<i64>(); let second = first }", "owned values cannot be copied"),
    ("func take(values: List<i64>) {} func main() { let values = List<i64>(); take(values) }", "use move"),
    ("func main() { let values = List<i64>(); let moved = move values; print(values.len()) }", "already moved"),
    ("func main() { let value = 1; let other = move value }", "does not own resources"),
    ("func main() { let values = List<i64>(); if true { let moved = move values }\nprint(values.len()) }", "may have been moved"),
    ("func take(v: List<i64>) {} func main() { let values = List<i64>(); if true { take(move values) } else { take(move values) }\nprint(values.len()) }", "already moved"),
    ("func take(v: List<i64>) {} func main() { let values = List<i64>(); for i in 0..3 { take(move values) } }", "is moved inside a loop"),
    ("func take(v: List<i64>) {} func main() { let values = List<i64>(); let mut i = 0; while i < 3 { i = i + 1; if i == 2 { take(move values); continue } } }", "is moved inside a loop"),
    ("func main() { while true { break; print(1) } }", "unreachable statement after break"),
    ("func make() -> List<i64> { return List<i64>() }\nfunc main() {\nwhile make().len() > 0 { print(1) }\n}", "must be stored in a variable before calling methods here"),
    ("func make() -> List<i64> { return List<i64>() }\nfunc main() {\nif true && make().len() == 0 { print(1) }\n}", "must be stored in a variable before calling methods here"),
    ("func size(values: &List<i64>) -> i64 { return values.len() } func main() { let values = List<i64>(); size(values) }", "cannot be copied"),
    ("func main() { let values = List<i64>(); let view = &values }", "cannot be stored"),
    ("func bad(values: &List<i64>) -> &List<i64> { return values } func main() {}", "cannot return borrowed"),
    ("func bad(values: &List<i64>) { values.add(1) } func main() {}", "requires a mutable list"),
    ("func use(view: &List<i64>, values: List<i64>) {} func main() { let values = List<i64>(); use(&values, move values) }", "borrow and move"),
    ("struct Bad { value: &List<i64> } func main() {}", "support only"),
    ("struct List { value: i64 } func main() {}", "reserved struct"),
    ("struct Pair { x: i64; x: i64 } func main() {}", "duplicate field"),
    ("struct Pair { x: i64 } func main() { let p = Pair() }", "missing field"),
    ("struct Pair { x: i64 } func main() { let p = Pair(x: 1, x: 2) }", "duplicate field"),
    ("struct Pair { x: i64 } func main() { let p = Pair(y: 1) }", "has no field"),
    ("struct Pair { x: i64 } func main() { let p = Pair(x: true) }", "expected i64"),
    ("struct Pair { x: i64 } func main() { let p = Pair(x: 1); print(p.y) }", "has no field"),
    ("struct Pair { x: i64 } func main() { let p = Pair(x: 1); print(p == p) }", "cannot be compared"),
    ("enum Empty {} func main() {}", "at least one variant"),
    ("enum Kind { One; One } func main() {}", "duplicate enum variant"),
    ("enum Kind { One } func main() { let value = Kind.Missing }", "has no variant"),
    ("enum Kind { One } func main() { let value: i64 = Kind.One }", "expected i64"),
    ("enum First { Value } enum Second { Value } func main() { print(First.Value == Second.Value) }", "expected First"),
    ("func main() { match 1 { } }", "requires an enum"),
    ("enum Kind { One; Two } func main() { match Kind.One { Kind.One => {} } }", "non-exhaustive match"),
    ("enum Kind { One } func main() { match Kind.One { Kind.One => {}; Kind.One => {} } }", "duplicate match arm"),
    ("enum Kind { One } func main() { match Kind.One { Kind.Missing => {} } }", "has no variant"),
    ("enum First { Value } enum Second { Value } func main() { match First.Value { Second.Value => {} } }", "expected enum First"),
];

#[test]
fn rejections() {
    let mut failures = Vec::new();
    for (source, message) in REJECTIONS {
        match compile_source(source, false, &[]) {
            Ok(_) => failures.push(format!("accepted: {}", source)),
            Err(error) => {
                let text = error.to_string();
                if !text.contains(message) {
                    failures.push(format!("{}\n  expected {:?}, got {:?}", source, message, text));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{} rejection case(s) failed:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn huge_integer_literal() {
    let source = format!("func main() {{ print({}) }}", "9".repeat(5000));
    let error = compile_source(&source, false, &[]).unwrap_err();
    assert!(error.to_string().contains("exceeds i64"), "{}", error);
}

#[test]
fn error_location() {
    match compile_source("func main() {\n    print(nope)\n}", false, &[]) {
        Err(esh::error::EshError::Compile(error)) => assert_eq!((error.token.line, error.token.column), (2, 11)),
        other => panic!("expected a compile error, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn comments_and_optional_semicolons() {
    compile_source("# heading\nfunc main() {\n// comment\nlet x = 1; print(x)\n}", false, &[]).unwrap();
}

#[test]
fn examples() {
    for (name, output) in [
        ("hello", "Hello from ʃ!\n"),
        ("fibonacci", "0\n1\n1\n2\n3\n5\n8\n13\n21\n34\n"),
        ("lexer_seed", "15\n3\ntrue\n"),
        ("lexer_tokens", "11\n3\n1\n2\n1\n1\ntrue\n"),
        ("list", "3\n25\n30\n40\n"),
        ("token", "true\n3\n1\n"),
        ("memory", "15\n2\n1\n0\n24\n"),
    ] {
        let source = std::fs::read_to_string(root().join("examples").join(format!("{}.esh", name))).unwrap();
        expect_output(&source, output);
    }
}

#[test]
fn precedence_types_and_strings() {
    expect_output(
        r#"func main() {
            print(2 + 3 * 4)
            print((2 + 3) * 4)
            print(!false && 1 < 2)
            print("ʃ is alive: %s \"yes\"")
            print("abc" == "abc")
            print("abc" != "def")
            print(-9223372036854775808)
            print(-7 / 3)
            print(-7 % 3)
        }"#,
        "14\n20\ntrue\nʃ is alive: %s \"yes\"\ntrue\ntrue\n-9223372036854775808\n-2\n-1\n",
    );
}

#[test]
fn scopes_and_names() {
    expect_output(
        r#"func switch(int: i64) -> i64 { return int + 1 }
        func main() {
            let x = 1
            if true { let x = 2; print(x) }
            print(x)
            print(switch(3))
        }"#,
        "2\n1\n4\n",
    );
}

#[test]
fn else_if_and_short_circuit() {
    expect_output(
        r#"func fail() -> bool { print(999); return true }
        func main() {
            print(false && fail())
            print(true || fail())
            if false { print(1) } else if true { print(2) } else { print(3) }
        }"#,
        "false\ntrue\n2\n",
    );
}

#[test]
fn evaluation_order_and_loop_condition() {
    expect_output(
        r#"func mark(n: i64) -> i64 { print(n); return n }
        func pair(a: i64, b: i64) -> i64 { return a + b }
        func condition(n: i64) -> bool { print(n); return n < 2 }
        func main() {
            print(pair(mark(1), mark(2)))
            print(mark(3) + mark(4))
            let mut n = 0
            while condition(n) {
                if true { print(10) } else { print(20) }
                n = n + 1
            }
        }"#,
        "1\n2\n3\n3\n4\n7\n0\n10\n1\n10\n2\n",
    );
}

#[test]
fn runtime_traps() {
    for (expression, message) in [
        ("9223372036854775807 + 1", "overflow"),
        ("-9223372036854775808 - 1", "overflow"),
        ("9223372036854775807 * 2", "overflow"),
        ("-9223372036854775808 * -1", "overflow"),
        ("-9223372036854775808 / -1", "overflow"),
        ("-(-9223372036854775808)", "overflow"),
        ("1 / 0", "division by zero"),
        ("1 % 0", "division by zero"),
        ("\"x\".byte_at(-1)", "string byte index out of bounds"),
        ("\"x\".byte_at(1)", "string byte index out of bounds"),
        ("\"abc\".slice_eq(-1, 1, \"a\")", "string slice out of bounds"),
        ("\"abc\".slice_eq(1, 4, \"bc\")", "string slice out of bounds"),
        ("1e300.to_i64()", "cannot be represented as i64"),
        ("300.to_u8()", "cannot be represented as u8"),
    ] {
        expect_trap(&format!("func main() {{ print({}) }}", expression), message);
    }
    for (source, message) in [
        ("func main() { let bytes = List<i64>(); print(bytes.slice_eq(1, 0, \"\")) }", "byte-list slice out of bounds"),
        ("func main() { let values = List<i64>(); print(values.get(0)) }", "list index out of bounds"),
        ("func main() { let mut values = List<i64>(); values.add(1); print(values.get(-1)) }", "list index out of bounds"),
        ("func main() { let mut values = List<i64>(); print(values.pop()) }", "cannot pop an empty list"),
        ("func main() { unsafe { print(null<i64>().get(0)) } }", "null pointer dereference"),
        ("func main() { unsafe { let p = alloc<i64>(0) } }", "allocation count must be positive"),
        ("func main() { let x: u8 = 200; print(x + 100) }", "integer overflow"),
        ("func main() { let x: u32 = 0; print(x - 1) }", "integer overflow"),
        ("func main() { let a = [1, 2]; let i = 2; print(a[i]) }", "array index out of bounds"),
        ("func main() { let x: u8 = 1; print(x << 9) }", "shift amount out of range"),
        ("func main() { panic(\"custom failure\") }", "custom failure"),
    ] {
        expect_trap(source, message);
    }
}

#[test]
fn string_byte_methods_and_slices() {
    expect_output(
        r#"func main() {
            let text = "Aéʃ"
            print(text.len())
            print(text.byte_at(0))
            print(text.byte_at(1))
            print(text.byte_at(text.len() - 1))
            let source = "let answer"
            print(source.slice_eq(0, 3, "let"))
            print(source.slice_eq(4, 6, "answer"))
            print(source.slice_eq(4, 5, "answer"))
            print(source.slice_eq(0, 3, "func"))
        }"#,
        "5\n65\n195\n131\ntrue\ntrue\nfalse\nfalse\n",
    );
}

#[test]
fn file_read_bytes() {
    let temp = TempDir::new("read-bytes");
    let path = temp.path().join("source.esh");
    std::fs::write(&path, b"ESH\n\x00").unwrap();
    let quoted = format!("{:?}", path.to_string_lossy());
    expect_output(
        &format!(
            "func main() {{\n let bytes = File.read_bytes({})\n print(bytes.len())\n print(bytes.get(0))\n print(bytes.get(3))\n print(bytes.get(4))\n}}",
            quoted
        ),
        "5\n69\n10\n0\n",
    );
    let missing = format!("{:?}", format!("{}.missing", path.to_string_lossy()));
    expect_trap(&format!("func main() {{ let bytes = File.read_bytes({}) }}", missing), "could not open file");
}

#[test]
fn lists() {
    expect_output(
        r#"func main() {
            let mut bytes = List<i64>()
            bytes.add(108)
            bytes.add(101)
            bytes.add(116)
            print(bytes.slice_eq(0, 3, "let"))
            print(bytes.slice_eq(0, 2, "let"))
            let mut scores = List<i64>()
            scores.add(10)
            scores.add(20)
            scores.add(30)
            print(scores.len())
            print(scores.get(1))
            scores.set(1, 25)
            print(scores.get(1))
            print(scores.pop())
            print(scores.len())
            scores.clear()
            print(scores.len())
        }"#,
        "true\nfalse\n3\n20\n25\n30\n2\n0\n",
    );
}

#[test]
fn structs_and_enums() {
    expect_output(
        r#"struct Token {
            kind: i64
            start: i64
            length: i64
            valid: bool
        }

        func token_end(token: Token) -> i64 {
            return token.start + token.length
        }

        func main() {
            let token = Token(kind: 3, start: 5, length: 4, valid: true)
            let copy = token
            print(copy.kind)
            print(token_end(copy))
            print(copy.valid)
        }"#,
        "3\n9\ntrue\n",
    );
    expect_output(
        r#"enum TokenKind {
            Number
            Plus
            Eof
        }

        struct Token {
            kind: TokenKind
            start: i64
        }

        func is_number(kind: TokenKind) -> bool {
            return kind == TokenKind.Number
        }

        func main() {
            let token = Token(kind: TokenKind.Number, start: 4)
            print(is_number(token.kind))
            print(token.kind != TokenKind.Eof)
            print(token.start)
        }"#,
        "true\ntrue\n4\n",
    );
}

#[test]
fn lists_of_copyable_values() {
    expect_output(
        r#"enum TokenKind { Number; Eof }
        struct Token { kind: TokenKind; start: i64 }

        func main() {
            let mut tokens = List<Token>()
            tokens.add(Token(kind: TokenKind.Number, start: 2))
            tokens.add(Token(kind: TokenKind.Eof, start: 5))
            print(tokens.len())
            print(tokens.get(0).start)
            print(tokens.get(1).kind == TokenKind.Eof)
            tokens.set(0, Token(kind: TokenKind.Number, start: 3))
            print(tokens.get(0).start)
            print(tokens.pop().start)

            let mut flags = List<bool>()
            flags.add(true)
            print(flags.get(0))

            let mut names = List<str>()
            names.add("esh")
            print(names.get(0))
        }"#,
        "2\n2\ntrue\n3\n5\ntrue\nesh\n",
    );
}

#[test]
fn exhaustive_enum_match() {
    expect_output(
        r#"enum TokenKind { Identifier; Number; Eof }

        func code(kind: TokenKind) -> i64 {
            match kind {
                TokenKind.Identifier => { return 10 }
                TokenKind.Number => { return 20 }
                TokenKind.Eof => { return 30 }
            }
        }

        func main() {
            let kind = TokenKind.Number
            match kind {
                TokenKind.Identifier => { print("identifier") }
                TokenKind.Number => { print("number") }
                TokenKind.Eof => { print("eof") }
            }
            print(code(TokenKind.Eof))
        }"#,
        "number\n30\n",
    );
}

#[test]
fn owned_list_moves_and_borrows() {
    expect_output(
        r#"func make_values() -> List<i64> {
            let mut values = List<i64>()
            values.add(7)
            values.add(9)
            return move values
        }

        func consume(values: List<i64>) -> i64 {
            return values.len()
        }

        func main() {
            let values = make_values()
            print(values.get(0))
            print(consume(move values))

            let first = List<str>()
            let second = move first
            print(second.len())
        }"#,
        "7\n2\n0\n",
    );
    expect_output(
        r#"func first(values: &List<i64>) -> i64 {
            return values.get(0)
        }

        func size(values: &List<i64>) -> i64 {
            return values.len()
        }

        func size_again(values: &List<i64>) -> i64 {
            return size(values)
        }

        func main() {
            let mut values = List<i64>()
            values.add(41)
            values.add(42)
            print(first(&values))
            print(size_again(&values))
            print(values.len())
        }"#,
        "41\n2\n2\n",
    );
}

#[test]
fn implicit_return_moves() {
    expect_output(
        r#"func pick(flag: bool) -> List<i64> {
            let mut values = List<i64>()
            values.add(1)
            if flag {
                values.add(2)
                return values
            }
            return values
        }
        func main() {
            let a = pick(true)
            let b = pick(false)
            print(a.len())
            print(b.len())
        }"#,
        "2\n1\n",
    );
}

#[test]
fn arithmetic_edges_and_floats() {
    expect_output(
        r#"func main() {
            print(-9223372036854775808 % -1)
            print(-9223372036854775808 * 1)
            print(0 * -9223372036854775808)
            print(-3 * -4)
            print(-3 * 4)
            print(3 * -4)
        }"#,
        "0\n-9223372036854775808\n0\n12\n-12\n-12\n",
    );
    expect_output(
        r#"struct Point { x: f64; y: f64 }
        func average(a: f64, b: f64) -> f64 { return (a + b) / 2.0 }
        func main() {
            let point = Point(x: 1.5, y: 2.5)
            print(average(point.x, point.y))
            print(-1.25 * 4.0)
            print(1.5 < 2.0)
            let mut values = List<f64>()
            values.add(3.25)
            print(values.get(0))
        }"#,
        "2\n-5\ntrue\n3.25\n",
    );
}

#[test]
fn print_string_interpolation() {
    expect_output(
        r#"func twice(value: i64) -> i64 { return value * 2 }
        func main() {
            let name = "ESH"
            let version = 1.5
            let ready = true
            print(f"{name} v{version}: ready={ready}; braces={{ok}}")
            print(f"math={twice(4) + 1}, query={name.starts_with(\"E\")}")
        }"#,
        "ESH v1.5: ready=true; braces={ok}\nmath=9, query=true\n",
    );
}

#[test]
fn string_queries_and_numeric_conversions() {
    expect_output(
        r#"func main() {
            let text = "esh language"
            print(text.starts_with("esh"))
            print(text.ends_with("language"))
            print(text.contains("lang"))
            print(text.contains("rust"))
            print(5.to_f64() / 2.0)
            print(3.9.to_i64())
            print((-3.9).to_i64())
        }"#,
        "true\ntrue\ntrue\nfalse\n2.5\n3\n-3\n",
    );
}

#[test]
fn automatic_box_memory() {
    expect_output(
        r#"struct Point { x: i64; y: i64 }
        func make(value: i64) -> Box<i64> { return Box(value) }
        func consume(value: Box<Point>) -> i64 { return value.get().x + value.get().y }
        func main() {
            let mut count = make(4)
            count.set(count.get() * 10)
            print(count.get())
            let point = Box(Point(x: 2, y: 3))
            print(consume(move point))
            let moved = move count
            print(moved.get())
        }"#,
        "40\n5\n40\n",
    );
}

#[test]
fn manual_pointer_memory() {
    expect_output(
        r#"struct Node { value: i64; next: Ptr<Node> }
        func sum(head: Ptr<Node>) -> i64 {
            let mut total = 0
            let mut current = head
            unsafe {
                while !current.is_null() {
                    total = total + current.get(0).value
                    current = current.get(0).next
                }
            }
            return total
        }
        func main() {
            unsafe {
                let first = alloc<Node>(2)
                let second = first.offset(1)
                second.set(0, Node(value: 5, next: null<Node>()))
                first.set(0, Node(value: 7, next: second))
                print(sum(first))
                print(first.get(0).next == second)
                let mut grown = alloc<i64>(1)
                grown.set(0, 3)
                grown = realloc(grown, 2)
                grown.set(1, 4)
                print(grown.get(0) * grown.get(1))
                free(grown)
                free(first)
            }
            print(null<i64>().is_null())
        }"#,
        "12\ntrue\n12\ntrue\n",
    );
}

#[test]
fn object_oriented() {
    expect_output(
        r#"interface Shape { func area() -> i64 }
        struct Square : Shape {
            side: i64
            func area() -> i64 { return self.side * self.side }
        }
        struct Counter {
            priv count: i64
            static func new() -> Counter { return Counter(count: 0) }
            mut func bump(by: i64) { self.count = self.count + by }
            func value() -> i64 { return self.count }
        }
        func total(first: &Shape, second: &Shape) -> i64 { return first.area() + second.area() }
        func main() {
            let a = Square(side: 3)
            let b = Square(side: 4)
            print(total(&a, &b))
            let mut counter = Counter.new()
            counter.bump(2)
            counter.bump(5)
            print(counter.value())
        }"#,
        "25\n7\n",
    );
}

#[test]
fn data_oriented() {
    expect_output(
        r#"struct Vec2 { x: i32; y: i32 }
        struct World { positions: [Vec2; 4]; flags: [u8; 4] }
        func sum_x(world: &World) -> i32 {
            let mut total: i32 = 0
            for i in 0..4 { total = total + world.positions[i].x }
            return total
        }
        func main() {
            let mut world = World(positions: [Vec2(x: 0, y: 0); 4], flags: [0; 4])
            for i in 0..4 {
                world.positions[i].x = i.to_i32() * 10
                world.flags[i] = 1 << i.to_u8()
            }
            print(sum_x(&world))
            print(world.flags[3])
            print(0xFF)
            let big: u64 = 18446744073709551615
            print(big)
            print(big.wrapping_add(2))
            let small: i8 = -128
            print(small.to_i64())
            print(255.to_u8())
            print(3.75.to_i32())
            let mut found = -1
            for i in 0..10 {
                if i == 2 { continue }
                if i * i > 20 { found = i; break }
            }
            print(found)
            print(size_of<Vec2>())
            print(7.min(3).max(5))
        }"#,
        "60\n8\n255\n18446744073709551615\n1\n-128\n255\n3\n5\n8\n5\n",
    );
}

#[test]
fn generics() {
    expect_output(
        r#"interface Named { func name() -> str }
        struct Cat : Named { lives: i64; func name() -> str { return "cat" } }
        struct Pair<A, B> {
            first: A
            second: B
            func swap() -> Pair<B, A> { return Pair<B, A>(first: self.second, second: self.first) }
        }
        struct Stack<T> {
            priv items: List<T>
            static func new() -> Stack<T> { return Stack<T>(items: List<T>()) }
            mut func push(value: T) { self.items.add(value) }
            mut func pop() -> T { return self.items.pop() }
        }
        func largest<T: Number>(a: T, b: T) -> T {
            if a > b { return a }
            return b
        }
        func first<T>(values: &List<T>) -> T { return values.get(0) }
        func describe<T: Named>(thing: &T) -> str { return thing.name() }
        func main() {
            print(largest(3, 9))
            let small: u8 = 200
            print(largest(small, 7))
            print(largest<f64>(1.5, 2.5))
            let swapped = Pair(first: 1, second: "one").swap()
            print(swapped.first)
            print(swapped.second)
            let mut words = Stack<str>.new()
            words.push("a")
            words.push("b")
            print(words.pop())
            let mut values = List<i32>()
            values.add(5)
            print(first(&values))
            let cat = Cat(lives: 9)
            print(describe(&cat))
        }"#,
        "9\n200\n2.5\none\n1\nb\n5\ncat\n",
    );
}

#[test]
fn drop_order() {
    expect_output(
        r#"struct Noisy {
            id: i64
            mut func drop() { print(f"drop {self.id}") }
        }
        struct Holder { first: Noisy; second: Noisy }
        func consume(value: Noisy) { print("consumed") }
        func main() {
            let a = Noisy(id: 1)
            let b = Noisy(id: 2)
            consume(move a)
            let h = Holder(first: Noisy(id: 3), second: Noisy(id: 4))
            for i in 0..2 {
                let temp = Noisy(id: 10 + i)
                if i == 0 { continue }
            }
            print("end")
        }"#,
        "consumed\ndrop 1\ndrop 10\ndrop 11\nend\ndrop 4\ndrop 3\ndrop 2\n",
    );
}

#[test]
fn freestanding_object() {
    let code = compile_source(
        "export func esh_panic(message: str) { while true {} }\nexport func add_u32(a: u32, b: u32) -> u32 { return a + b }",
        true,
        &[],
    )
    .unwrap();
    assert!(!code.contains("stdio.h"));
    assert!(!code.contains("int main"));
    compile_freestanding_c(&code);
    let error = compile_source("export func f() { print(1) }", true, &[]).unwrap_err();
    assert!(error.to_string().contains("hosted build"), "{}", error);
}

#[test]
fn std_ui_freestanding() {
    let code = compile_source(
        r#"import std.ui.*
export func esh_alloc_bytes(size: usize) -> Ptr<u8> { return null<u8>() }
export func esh_realloc_bytes(memory: Ptr<u8>, size: usize) -> Ptr<u8> { return null<u8>() }
export func esh_free_bytes(memory: Ptr<u8>) {}
export func draw(framebuffer: Ptr<u32>) {
    let mut canvas = Canvas.wrap(framebuffer, 640, 480)
    let font = Font.default()
    canvas.clear(rgb(0, 0, 64))
    canvas.text(&font, 10, 10, "kernel ui", rgb(255, 255, 255), 2)
}"#,
        true,
        &[],
    )
    .unwrap();
    compile_freestanding_c(&code);
}

/// Views (`str` from an owned value, and anything holding one) must not
/// outlive or alias their owner: the borrow checker's rejections.
const BORROW_ERRORS: &[(&str, &str)] = &[
    // Returning a view of a local.
    ("import std.text.String\nfunc f() -> str {\n let s = String.from(\"x\")\n return s.as_str()\n}\nfunc main() {}", "cannot return a borrow of 's'"),
    // Owned parameters are dropped by the callee too.
    ("import std.text.String\nfunc f(s: String) -> str {\n return s.as_str()\n}\nfunc main() {}", "cannot return a borrow of 's'"),
    // Changing the owner while a view is used later (the view could dangle after a reallocation).
    ("import std.text.String\nfunc main() {\n let mut s = String.from(\"x\")\n let v = s.as_str()\n s.push(\"y\")\n print(v)\n}", "cannot change 's' while it is borrowed: 'v' borrows it (borrowed at line 4) and is still used at line 6"),
    // Moving the owner while a struct holds a view of it.
    ("import std.text.String\nstruct H { name: str }\nfunc main() {\n let s = String.from(\"x\")\n let h = H(name: s.as_str())\n let t = move s\n print(h.name)\n}", "cannot move 's' while it is borrowed"),
    // A list outlives the String its element points into.
    ("import std.text.String\nfunc main() {\n let mut names = List<str>()\n if true {\n  let s = String.from(\"x\")\n  names.add(s.as_str())\n }\n print(names.get(0))\n}", "'s' does not live long enough"),
    // Elision: a function returning a view borrows from its arguments.
    ("import std.text.String\nfunc pick(a: &String) -> str { return a.as_str() }\nfunc main() {\n let mut v = \"x\"\n if true {\n  let s = String.from(\"y\")\n  v = pick(&s)\n }\n print(v)\n}", "'s' does not live long enough"),
    // An argument cannot borrow the value its call changes.
    ("import std.text.String\nfunc main() {\n let mut s = String.from(\"x\")\n s.push(s.as_str())\n}", "an argument of this call borrows it"),
    // Across loop iterations: v is printed at the top of the next iteration.
    ("import std.text.String\nfunc main() {\n let mut s = String.from(\"x\")\n let mut v = \"start\"\n for i in 0..3 {\n  print(v)\n  v = s.as_str()\n  s.push(\"y\")\n }\n}", "cannot change 's' while it is borrowed"),
    // Storing a view of a method's local in self.
    ("import std.text.String\nstruct Keep {\n name: str\n mut func set() {\n  let s = String.from(\"x\")\n  self.name = s.as_str()\n }\n}\nfunc main() {\n let mut k = Keep(name: \"a\")\n k.set()\n}", "cannot store a borrow of 's' in self"),
    // A struct that points into its own buffer would dangle when the buffer grows.
    ("import std.text.String\nstruct Doc {\n buf: String\n view: str\n mut func grow() {\n  self.view = self.buf.as_str()\n  self.buf.push(\"more\")\n }\n}\nfunc main() {\n let mut d = Doc(buf: String.from(\"a\"), view: \"b\")\n d.grow()\n}", "cannot change 'self.buf' while it is borrowed"),
    // drop() may read the views a value holds, so they must outlive it.
    ("import std.text.String\nstruct Loud {\n name: str\n mut func drop() { print(self.name) }\n}\nfunc main() {\n let mut l = Loud(name: \"a\")\n let s = String.from(\"b\")\n l.name = s.as_str()\n}", "'s' does not live long enough"),
];

#[test]
fn borrow_errors() {
    let mut failures = Vec::new();
    for (source, message) in BORROW_ERRORS {
        match compile_source(source, false, &[]) {
            Ok(_) => failures.push(format!("accepted:\n{}", source)),
            Err(error) if !error.to_string().contains(message) => {
                failures.push(format!("{}\n  expected {:?}, got {:?}", source, message, error.to_string()))
            }
            Err(_) => {}
        }
    }
    assert!(failures.is_empty(), "{} borrow case(s) failed:\n{}", failures.len(), failures.join("\n"));
}

/// Valid borrowing patterns: these must compile and run correctly.
#[test]
fn borrows_that_are_fine() {
    expect_output(
        r#"import std.text.String
struct Named { name: str }
struct Pair {
    left: String
    right: String
    mut func touch() {
        # Disjoint fields: reading one while changing the other is fine.
        let view = self.left.as_str()
        self.right.push("!")
        print(view)
    }
}
func longest(a: &String, b: &String) -> str {
    if a.len() >= b.len() { return a.as_str() }
    return b.as_str()
}
func first_word(text: str) -> str { return text }
func main() {
    let mut s = String.from("hello")
    # Not used after the change: the borrow has ended.
    let early = s.as_str()
    print(early)
    s.push(" world")
    # A fresh view after the change is fine.
    let mut v = "none"
    s.push("!")
    v = s.as_str()
    print(v)
    let other = String.from("hi")
    print(longest(&s, &other))
    let n = Named(name: first_word(s.as_str()))
    print(n.name)
    # Views created and used inside each loop iteration.
    for i in 0..2 {
        let line = s.as_str()
        print(line.len())
        s.push("?")
    }
    let mut p = Pair(left: String.from("L"), right: String.from("R"))
    p.touch()
    print(p.right.as_str())
    # Static strings never borrow.
    let mut names = List<str>()
    names.add("static")
    s.push(".")
    print(names.get(0))
}
"#,
        "hello\nhello world!\nhello world!\nhello world!\n12\n13\nL\nR!\nstatic\n",
    );
}

#[test]
fn moves_in_control_flow() {
    // Drop flags: each value is dropped exactly once, on whichever path it was not moved.
    expect_output(
        r#"struct Noisy {
    id: i64
    mut func drop() { print(f"drop {self.id}") }
}
func take(n: Noisy) { print(f"take {n.id}") }
func pick(flag: bool) {
    let a = Noisy(id: 1)
    if flag { take(move a) }
    print("end of pick")
}
func choose(kind: i64) {
    let b = Noisy(id: 2)
    let c = Noisy(id: 3)
    if kind == 0 {
        take(move b)
    } else if kind == 1 {
        take(move c)
    } else {
        take(move b)
        take(move c)
    }
}
func search() {
    let d = Noisy(id: 4)
    for i in 0..5 {
        if i == 2 {
            take(move d)
            break
        }
    }
    print("after loop")
}
func early(flag: bool) -> i64 {
    let e = Noisy(id: 5)
    if flag {
        take(move e)
        return 1
    }
    print("kept e")
    return 0
}
func main() {
    pick(true)
    pick(false)
    choose(0)
    choose(1)
    choose(2)
    search()
    print(early(true))
    print(early(false))
}
"#,
        "take 1\ndrop 1\nend of pick\nend of pick\ndrop 1\n\
         take 2\ndrop 2\ndrop 3\n\
         take 3\ndrop 3\ndrop 2\n\
         take 2\ndrop 2\ntake 3\ndrop 3\n\
         take 4\ndrop 4\nafter loop\n\
         take 5\ndrop 5\n1\nkept e\ndrop 5\n0\n",
    );
}

/// Option and Result: rejected uses.
const SUM_ERRORS: &[(&str, &str)] = &[
    ("func main() { let x = None }", "cannot infer the type of None"),
    ("func main() { let r = Ok(1) }", "cannot infer the full Result type"),
    ("func f() -> Option<i64> { return Some(true) } func main() {}", "expected i64, found bool"),
    ("func main() { let x: Option<i64> = Some(1)\nmatch x { Some(v) => { print(v) } } }", "non-exhaustive match; missing None"),
    ("func main() { let x: Option<i64> = Some(1)\nmatch x { Some(v) => {}\nNone(v) => {} } }", "None has no value to bind"),
    ("func main() { let x: Option<i64> = Some(1)\nmatch x { Some => {}\nNone => {} } }", "Some needs a name"),
    ("func main() { let r: Result<i64, str> = Ok(1)\nmatch r { Some(v) => {}\nNone => {} } }", "expected a Ok or Err pattern"),
    ("func main() { let x: Option<i64> = Some(1)\nprint(x.is_ok()) }", "has no method 'is_ok'"),
    ("func f() -> i64 { let x: Option<i64> = None\nreturn x? } func main() {}", "? on an Option needs the function to return an Option"),
    ("func g() -> Result<i64, i64> { return Ok(1) } func f() -> Result<i64, str> { return Ok(g()?) } func main() {}", "error type i64"),
    ("func main() { print(5?) }", "? needs an Option or Result"),
    ("func f() -> Option<List<i64>> { return Some(List<i64>()) }\nfunc main() { let x = f()\nlet a = x.unwrap()\nprint(x.is_some()) }", "already moved"),
    ("func f() -> Option<List<i64>> { return Some(List<i64>()) }\nfunc main() { let x = f()\nmatch x { Some(v) => {}\nNone => {} }\nprint(x.is_some()) }", "already moved"),
    ("func f() -> Option<List<i64>> { return None }\nfunc main() { let x = f()\nlet d = List<i64>()\nlet a = x.unwrap_or(move d) }", "a default that is a variable would be lost"),
    ("struct H { o: Option<List<i64>> }\nfunc main() { let h = H(o: None)\nlet v = h.o.unwrap() }", "cannot be done to a field"),
    ("func main() { let Some = 1 }", "reserved name"),
    ("func main() { let x: Option<&List<i64>> = None }", "unsupported Option payload"),
    ("func main() { let o: Option<i64> = Some(1)\nprint(o.take().unwrap()) }", "take needs a mutable variable"),
    ("func main() { let o: Option<i64> = None\nif let None = o { print(1) } }", "expected Some(name), Ok(name), or Err(name) after let"),
    ("func main() { print(5 ?? 1) }", "?? needs an Option or Result"),
    ("import std.text.String\nfunc main() { let a: Option<String> = None\nlet s = String.from(\"x\")\nlet w = a ?? move s }", "a default that is a variable would be lost"),
    ("import std.text.String\nfunc main() { let a: Option<String> = None\nlet w = a ?? String.from(\"x\")\nprint(a.is_some()) }", "already moved"),
    ("import std.text.String\nstruct W { o: Option<String> }\nfunc main() { let mut w = W(o: None)\nmatch w.o { Some(s) => {}\nNone => {} } }", "match on field.take()"),
];

#[test]
fn option_result_errors() {
    let mut failures = Vec::new();
    for (source, message) in SUM_ERRORS {
        match compile_source(source, false, &[]) {
            Ok(_) => failures.push(format!("accepted:\n{}", source)),
            Err(error) if !error.to_string().contains(message) => {
                failures.push(format!("{}\n  expected {:?}, got {:?}", source, message, error.to_string()))
            }
            Err(_) => {}
        }
    }
    assert!(failures.is_empty(), "{} case(s) failed:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn option_unwrap_traps() {
    expect_trap("func main() { let x: Option<i64> = None\nprint(x.unwrap()) }", "called unwrap on None");
    expect_trap("func main() { let r: Result<i64, str> = Err(\"no\")\nprint(r.expect(\"needed a value\")) }", "needed a value");
    expect_trap("func main() { let r: Result<i64, str> = Ok(1)\nprint(r.unwrap_err()) }", "called unwrap_err on an Ok value");
}

/// Lists of owned values: elements are used in place and never copied or
/// moved out, and views into an element end when the list changes.
const OWNED_LIST_ERRORS: &[(&str, &str)] = &[
    ("let v = names[0].as_str()\nnames.add(String.from(\"x\"))\nprint(v)", "cannot change 'names' while it is borrowed"),
    ("let v = names[0].as_str()\nnames[0] = String.from(\"q\")\nprint(v)", "cannot change 'names' while it is borrowed"),
    ("let v = names[1].as_str()\nnames.clear()\nprint(v)", "cannot change 'names' while it is borrowed"),
    ("let v = names[1].as_str()\nlet r = names.remove(0)\nprint(v)", "cannot change 'names' while it is borrowed"),
    ("let v = names[1].as_str()\nnames.swap(0, 1)\nprint(v)", "cannot change 'names' while it is borrowed"),
    ("let v = names[1].as_str()\nnames.pop()\nprint(v)", "cannot change 'names' while it is borrowed"),
    ("names[0].push(names[0].as_str())", "an argument of this call borrows it"),
    ("let s = names[0]", "owned list elements cannot be copied out"),
    ("let s = names.get(0)", "get would copy an owned"),
    ("let s = move names[0]", "move requires a named owned value"),
    ("let v = names[0].as_str()\nlet other = move names\nprint(v)", "cannot move 'names' while it is borrowed"),
    ("let mut h = Holder(name: String.from(\"a\"))\nlet v = h.name.as_str()\nh.name = String.from(\"b\")\nprint(v)", "cannot change 'h.name'"),
    ("let s = String.from(\"z\")\nnames.add(s)", "use move to transfer ownership"),
    ("let s = String.from(\"z\")\nnames.add(move s)\nprint(s.as_str())", "already moved"),
    ("let fixed = fill()\nfixed[0].push(\"x\")", "requires a mutable receiver"),
    ("let fixed = fill()\nfixed[0] = String.from(\"x\")", "is immutable"),
];

const OWNED_LIST_HEADER: &str = "import std.text.String
struct Holder {
    name: String
}
func fill() -> List<String> {
    let mut names = List<String>()
    names.add(String.from(\"ab\"))
    return names
}
func main() {
let mut names = fill()
";

#[test]
fn owned_list_errors() {
    let mut failures = Vec::new();
    for (body, message) in OWNED_LIST_ERRORS {
        let source = format!("{}{}\n}}\n", OWNED_LIST_HEADER, body);
        match compile_source(&source, false, &[]) {
            Ok(_) => failures.push(format!("accepted:\n{}", body)),
            Err(error) if !error.to_string().contains(message) => {
                failures.push(format!("{}\n  expected {:?}, got {:?}", body, message, error.to_string()))
            }
            Err(_) => {}
        }
    }
    assert!(failures.is_empty(), "{} case(s) failed:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn owned_list_traps() {
    expect_trap("func main() { let mut l = List<List<i64>>()\nl[0].add(1) }", "list index out of bounds");
    expect_trap("func main() { let mut l = List<i64>()\nl.insert(1, 5) }", "list index out of bounds");
}

#[test]
fn str_views() {
    // Views of a view keep the owner borrowed.
    let source = "import std.text.String\nfunc main() {\nlet mut s = String.from(\"abcdef\")\nlet v = s.as_str().slice(1, 3)\ns.push(\"x\")\nprint(v)\n}\n";
    let error = compile_source(source, false, &[]).unwrap_err().to_string();
    assert!(error.contains("cannot change 's' while it is borrowed"), "{}", error);
    let source = "export func shout() -> str { return \"x\" }\nexport func kernel_main() {}\n";
    let error = compile_source(source, true, &[]).unwrap_err().to_string();
    assert!(error.contains("exported functions cannot return str"), "{}", error);
    expect_trap("func main() { print(\"abc\".slice(2, 1)) }", "string slice out of bounds");
    expect_trap("func main() { print(\"abc\".slice(0, 4)) }", "string slice out of bounds");
    expect_trap("func main() { panic(\"abcdef\".slice(1, 3)) }", "ESH runtime error: bc");
}

const SERVICE_HEADER: &str = "interface Clock {\n    func now() -> i64\n}\nstruct SystemClock : Clock {\n    func now() -> i64 { return 1000 }\n}\n\
struct FixedClock : Clock {\n    at: i64\n    func now() -> i64 { return self.at }\n}\nservice clock: Clock default SystemClock\n\
func elapsed(start: i64) -> i64 uses clock { return clock.now() - start }\n";

/// Services: using one must be declared, and a provider stays borrowed.
const SERVICE_ERRORS: &[(&str, &str)] = &[
    ("func f() -> i64 { return clock.now() }\nfunc main() {}", "add `uses clock` to its signature"),
    ("func f() -> i64 { return elapsed(1) }\nfunc main() {}", "or call it inside `with clock = ...`"),
    ("func f() -> i64 uses elapsed { return 1 }\nfunc main() {}", "'elapsed' is not a service"),
    (
        "struct Big : Clock {\n    items: List<i64>\n    func now() -> i64 { return 5 }\n}\nfunc main() {\nlet b = Big(items: List<i64>())\nwith clock = &b {\nlet taken = move b\nprint(elapsed(0))\n}\n}",
        "cannot move 'b' while it is borrowed: 'with clock' borrows it",
    ),
    ("struct Sneaky : Clock {\n    x: i64\n    func now() -> i64 uses clock { return 1 }\n}\nfunc main() {}", "so it cannot use services"),
    ("service other: Clock default FixedClock\nfunc main() {}", "must have no fields"),
    ("func main() {\nwith nothing = 5 { print(1) }\n}", "'nothing' is not a service"),
];

#[test]
fn service_errors() {
    let mut failures = Vec::new();
    for (body, message) in SERVICE_ERRORS {
        let source = format!("{}{}\n", SERVICE_HEADER, body);
        match compile_source(&source, false, &[]) {
            Ok(_) => failures.push(format!("accepted:\n{}", body)),
            Err(error) if !error.to_string().contains(message) => {
                failures.push(format!("{}\n  expected {:?}, got {:?}", body, message, error.to_string()))
            }
            Err(_) => {}
        }
    }
    assert!(failures.is_empty(), "{} case(s) failed:\n{}", failures.len(), failures.join("\n"));
}

/// Built-in list methods and `for ... in` over lists.
const LIST_ERRORS: &[&str] = &[
    "import std.text.*\nfunc main() {\nlet mut names = List<String>()\nnames.sort()\n}",
    "func main() {\nlet xs = List<i64>()\nxs.sort()\n}",
    "func main() {\nlet mut xs = List<bool>()\nprint(xs.max().is_none())\n}",
    "import std.text.*\nfunc main() {\nlet names = List<String>()\nlet other = names.copy()\n}",
    "import std.text.*\nfunc main() {\nlet names = List<String>()\nfor n in names { print(n.len()) }\n}",
    "func main() {\nlet xs = List<i64>()\nxs.truncate(1, 2)\n}",
];

#[test]
fn list_method_errors() {
    let expected = [
        "needs numbers or str elements",
        "sort requires a mutable list",
        "needs numbers or str elements",
        "needs elements that can be copied",
        "for ... in cannot copy out owned",
        "truncate expects 1 argument, found 2",
    ];
    let mut failures = Vec::new();
    for (source, message) in LIST_ERRORS.iter().zip(expected.iter()) {
        match compile_source(source, false, &[]) {
            Ok(_) => failures.push(format!("accepted:\n{}", source)),
            Err(error) if !error.to_string().contains(message) => {
                failures.push(format!("{}\n  expected {:?}, got {:?}", source, message, error.to_string()))
            }
            Err(_) => {}
        }
    }
    assert!(failures.is_empty(), "{} case(s) failed:\n{}", failures.len(), failures.join("\n"));
}

/// Reassigning owned locals: allowed after a move, checked against views.
#[test]
fn owned_reassignment_errors() {
    let cases = [
        ("import std.text.*\nfunc main() {\nlet mut s = String.from(\"a\")\nlet v = s.as_str()\ns = String.from(\"b\")\nprint(v)\n}", "cannot change 's' while it is borrowed"),
        ("import std.text.*\nfunc main() {\nlet s = String.from(\"a\")\ns = String.from(\"b\")\n}", "is immutable"),
        ("struct W {\n    items: List<i64>\n    mut func reset() { self = W(items: List<i64>()) }\n}\nfunc main() {}", "self cannot be replaced"),
        ("import std.text.*\nfunc eat(s: String) {}\nfunc main() {\nlet mut s = String.from(\"a\")\nfor i in 0..2 {\neat(move s)\nif i == 0 { s = String.from(\"b\") }\n}\n}", "is moved inside a loop"),
    ];
    for (source, message) in cases {
        let error = compile_source(source, false, &[]).expect_err(source).to_string();
        assert!(error.contains(message), "{}\n  expected {:?}, got {:?}", source, message, error);
    }
}

/// `f().is_some()` on an owned Option must free the temporary (checked by
/// looking for the drop in the generated C).
#[test]
fn owned_sum_flag_check_frees_temporary() {
    let source = "func make() -> Option<List<i64>> { return Some(List<i64>()) }\nfunc main() { print(make().is_some()) }\n";
    let c = compile_source(source, false, &[]).expect("compiles");
    let call = c.find("bool esh_t").expect("flag temporary");
    assert!(c[call..].contains("_drop"), "the temporary is not dropped");
}
