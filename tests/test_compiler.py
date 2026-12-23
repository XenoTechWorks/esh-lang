"""Front-end rejection tests and native executable integration tests."""
from pathlib import Path
import json
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'bootstrap'))
from esh import CompileError, compile_source, compile_path


class FrontendTests(unittest.TestCase):
    def test_rejections(self):
        cases = [
            ('func main() { let n = 1; n = 2 }', 'immutable'),
            ('func main() { let n: bool = 1 }', 'expected bool'),
            ('func main() { print(missing) }', 'unknown variable'),
            ('func main() { absent() }', 'unknown function'),
            ('func main() { if 1 {} }', 'expected bool'),
            ('func main() { while "yes" {} }', 'expected bool'),
            ('func main() { let x = true + false }', 'expected i64'),
            ('func main() { print(1 == true) }', 'expected i64'),
            ('func main() { print() }', 'exactly one'),
            ('func main() { let x = print(1) }', 'only valid as a statement'),
            ('func main() { let x = 1; let x = 2 }', 'duplicate'),
            ('func main() {} func main() {}', 'duplicate'),
            ('func print() {} func main() {}', 'reserved function'),
            ('func f(x: i64, x: i64) {} func main() {}', 'duplicate'),
            ('func f(x: void) {} func main() {}', 'unsupported type'),
            ('func main(x: i64) {}', 'main must'),
            ('func main() -> i64 { return 1 }', 'main must'),
            ('func f() {}', 'requires func main'),
            ('func main() { return 1 }', 'expected void'),
            ('func f() {} func main() { return f() }', 'void return'),
            ('func main() { print(' + '9' * 5000 + ') }', 'exceeds i64'),
            ('func f() -> i64 { if true { return 1 } } func main() {}', 'every path'),
            ('func f(x: i64) {} func main() { f() }', 'expects 1'),
            ('func f(x: i64) {} func main() { f(true) }', 'expected i64'),
            ('func main() { if true { let x = 1 }; print(x) }', 'expected expression'),
            ('func main() { if true { let x = 1 } print(x) }', 'unknown variable'),
            ('func main() { return; print(1) }', 'unreachable'),
            ('func main() { print(9223372036854775808) }', 'exceeds i64'),
            ('func main() { let p = alloc<i64>(1) }', 'requires an unsafe block'),
            ('func main() { let p = null<i64>(); free(p) }', 'requires an unsafe block'),
            ('func main() { let p = null<i64>(); print(p.get(0)) }', 'requires an unsafe block'),
            ('func main() { let p = null<i64>(); p.set(0, 1) }', 'requires an unsafe block'),
            ('func main() { let b = Box(1); unsafe { free(b) } }', 'freed automatically'),
            ('func main() { let b = Box(1); b.set(2) }', 'mutable Box'),
            ('func main() { let b = Box(1); let c = move b; print(b.get()) }', 'already moved'),
            ('func main() { let b = Box(1); let c = b }', 'cannot be copied'),
            ('func main() { Box(1) }', 'must be stored'),
            ('func main() { let b = Box(List<i64>()) }', 'unsupported Box element'),
            ('func main() { unsafe { let p = alloc<Box<i64>>(1) } }', 'unsupported Ptr element'),
            ('func main() { unsafe { let p = alloc<i64>(true) } }', 'expected i64'),
            ('func free() {} func main() {}', 'reserved function'),
            ('struct Ptr { x: i64 } func main() {}', 'reserved struct'),
            ('func main() { print("bad\\q") }', 'invalid string escape'),
            ('func main() { let p = "x".as_ptr(); print(p.as_str()) }', 'requires an unsafe block'),
            ('func main() { unsafe { let p = alloc<i64>(1); print(p.as_str()) } }', 'no method'),
            ('func f() -> List<i64> { let l = List<i64>(); let m = move l; return l } func main() {}',
             'already moved'),
            # Object-oriented rules.
            ('struct A { priv x: i64 } func main() { let a = A(x: 1) }', 'private fields'),
            ('struct A { x: i64; priv func f() -> i64 { return 1 } } func main() { let a = A(x: 1); print(a.f()) }', 'is private'),
            ('struct A { x: i64; mut func bump() { self.x = self.x + 1 } } func main() { let a = A(x: 1); a.bump() }', 'mutable receiver'),
            ('struct A { x: i64; func bump() { self.x = 2 } } func main() {}', 'self is read-only'),
            ('struct A { x: i64; static func make() -> A { return A(x: 1) } } func main() { let a = A(x: 1); let b = a.make() }', 'static method'),
            ('struct A { x: i64; func get() -> i64 { return self.x } } func main() { let n = A.get() }', 'instance method'),
            ('interface I { func f() -> i64 } struct A : I { x: i64 } func main() {}', 'does not implement'),
            ('interface I { func f() -> i64 } struct A : I { x: i64; func f() -> bool { return true } } func main() {}', 'does not match'),
            ('interface I { func f() -> i64 } struct A { x: i64 } func use(i: &I) {} func main() { let a = A(x: 1); use(&a) }', 'does not implement'),
            ('interface I { func f() -> i64 } func main() { let x: I = 1 }', 'through a borrow'),
            ('struct A { b: B } struct B { a: A } func main() {}', 'contains itself by value'),
            # Data-oriented rules.
            ('func main() { let x: u8 = 256 }', 'exceeds u8 range'),
            ('func main() { let x: u8 = -1 }', 'exceeds u8 range'),
            ('func main() { let a: u8 = 1; let b: i32 = 2; print(a + b) }', 'expected u8'),
            ('func main() { let x: u32 = 1; print(-x) }', 'cannot negate unsigned'),
            ('func main() { print(1.5 & 2.5) }', 'bitwise operators require integers'),
            ('func main() { let a = [1, 2, 3]; a[0] = 5 }', 'immutable'),
            ('func main() { let a = [1, true] }', 'expected i64'),
            ('func main() { let a: [i64; 0] = [1] }', 'array length must be positive'),
            ('func main() { for i in 0..true {} }', 'expected i64'),
            ('func main() { break }', 'outside of a loop'),
            ('func main() { let n = 5; print(n.to_i64()) }', 'has no method'),
            # Kernel / FFI rules.
            ('extern func c_abs(x: i32) -> i32\nfunc main() { print(c_abs(1)) }', 'requires an unsafe block'),
            ('func main() { asm("hlt") }', 'requires an unsafe block'),
            ('func main() { let p = from_address<u8>(4096) }', 'requires an unsafe block'),
            ('export func main() {}', 'cannot be exported'),
            ('const X: i64 = 1 + 2\nfunc main() {}', 'must be literals'),
            # Generics, owned structs, drop().
            ('func id<T>(x: T) -> T { return x } func main() { let s = List<i64>(); let t = id(s) }', 'cannot be copied'),
            ('func pick<T>(a: T, b: T) -> T { return a } func main() { print(pick(1, true)) }', 'expected bool, found i64'),
            ('func make<T>() -> i64 { return 1 } func main() { print(make()) }', 'cannot infer type parameter T'),
            ('func big<T: Number>(a: T) -> T { return a } func main() { print(big("x")) }', 'does not satisfy T: Number'),
            ('interface I { func f() -> i64 } func use<T: I>(x: &T) {} struct A { x: i64 } func main() { let a = A(x: 1); use(&a) }', 'does not satisfy'),
            ('struct Box2<T> { v: T } func main() { let b: Box2 = Box2<i64>(v: 1) }', 'needs type arguments'),
            ('struct P<A, B> { a: A; b: B } func main() { let p: P<i64> = P<i64, i64>(a: 1, b: 2) }', 'expects 2 type arguments'),
            ('func f(x: i64) -> i64 { return x } func main() { print(f<i64>(1)) }', 'is not generic'),
            ('struct S { x: i64; func g<T>(v: T) {} } func main() {}', 'generic methods are not supported'),
            ('struct R { v: List<i64>; mut func drop() {} } func main() { let r = R(v: List<i64>()); let c = r }', 'cannot be copied'),
            ('struct R { v: List<i64> } func main() { let mut r = R(v: List<i64>()); r.drop() }', 'has no method'),
            ('struct R { x: i64; mut func drop() {} } func main() { let mut r = R(x: 1); r.drop() }', 'runs automatically'),
            ('struct R { x: i64; func drop() {} } func main() {}', 'mut func drop'),
            ('struct R { v: List<i64> } func main() { let r = R(v: List<i64>()); let v = r.v }', 'cannot be copied out'),
            ('struct R { v: List<i64> } func make() -> R { return R(v: List<i64>()) } func main() { print(make().v.len()) }', 'must be stored'),
            ('struct R { x: i64; mut func drop() {} } func main() { let r = R(x: 1); let l = List<R>() }', 'unsupported list element'),
            ('func main() { panic(1) }', 'expected str'),
            # Packages.
            ('import std.math.missing\nfunc main() {}', 'has no declaration'),
            ('package app\nimport std.math.*\nfunc main() { print(sqrt(4)) }', 'expected f64'),
            ('func main() { print("\\u0000") }', 'NUL'),
            ('func main() { print("\\ud800") }', 'surrogate'),
            ('func main() { print("unterminated) }', 'unterminated string'),
            ('func main() { print(f"hello {missing}") }', 'unknown variable'),
            ('func main() { print(f"hello {}") }', 'cannot be empty'),
            ('func main() {', 'closing brace'),
            ('import std.nothing.*\nfunc main() {}', 'unknown package'),
            ('func main() { let x: i128 = 1 }', 'unsupported type'),
            ('func main() { print(1.len()) }', 'type i64 has no method'),
            ('func main() { print("a".missing()) }', 'type str has no method'),
            ('func main() { print("a".len(1)) }', 'len expects 0'),
            ('func main() { print("a".byte_at()) }', 'byte_at expects 1'),
            ('func main() { print("a".contains()) }', 'contains expects 1'),
            ('func main() { print("a".starts_with(1)) }', 'expected str'),
            ('func main() { print(1.to_i64()) }', 'type i64 has no method'),
            ('func main() { print("a".byte_at(true)) }', 'expected i64'),
            ('func main() { print("abc".slice_eq(0, 1)) }', 'slice_eq expects 3'),
            ('func main() { print("abc".slice_eq(true, 1, "a")) }', 'expected i64'),
            ('func main() { let bytes = File.read_bytes() }', 'read_bytes expects 1'),
            ('func main() { let bytes = File.read_bytes(1) }', 'expected str'),
            ('func main() { let bytes = File.missing("x") }', 'File has no method'),
            ('func main() { let File = 1 }', 'reserved name'),
            ('func main() { let values = List<List<i64>>() }', 'unsupported list element'),
            ('func main() { let values = List<void>() }', 'unsupported list element'),
            ('func main() { let values = List<Missing>() }', 'unsupported list element'),
            ('func main() { let values = List<i64>(); print(values.add(1)) }', 'requires a mutable list'),
            ('func main() { let mut values = List<i64>(); values.missing() }', 'has no method'),
            ('func main() { let mut values = List<i64>(); values.add() }', 'add expects 1'),
            ('func main() { let mut values = List<i64>(); values.add(true) }', 'expected i64'),
            ('func main() { let values = List<i64>(); print(values.slice_eq(0, 1)) }', 'slice_eq expects 3'),
            ('func main() { let values = List<bool>(); print(values.slice_eq(0, 1, "x")) }', 'has no method'),
            ('func main() { let first = List<i64>(); let second = first }', 'owned values cannot be copied'),
            ('func main() { let mut values = List<i64>(); values = List<i64>() }', 'cannot be reassigned'),
            ('func take(values: List<i64>) {} func main() { let values = List<i64>(); take(values) }', 'use move'),
            ('func main() { let values = List<i64>(); let moved = move values; print(values.len()) }', 'already moved'),
            ('func main() { let value = 1; let other = move value }', 'does not own resources'),
            ('func main() { let values = List<i64>(); if true { let moved = move values } }', 'moves inside control flow'),
            ('func make() -> List<i64> { return List<i64>() } func main() { print(make().len()) }', 'must be stored'),
            ('func size(values: &List<i64>) -> i64 { return values.len() } func main() { let values = List<i64>(); size(values) }', 'cannot be copied'),
            ('func main() { let values = List<i64>(); let view = &values }', 'cannot be stored'),
            ('func bad(values: &List<i64>) -> &List<i64> { return values } func main() {}', 'cannot return borrowed'),
            ('func bad(values: &List<i64>) { values.add(1) } func main() {}', 'requires a mutable list'),
            ('func use(view: &List<i64>, values: List<i64>) {} func main() { let values = List<i64>(); use(&values, move values) }', 'borrow and move'),
            ('struct Bad { value: &List<i64> } func main() {}', 'support only'),
            ('struct Empty {} func main() {}', 'at least one field'),
            ('struct List { value: i64 } func main() {}', 'reserved struct'),
            ('struct Pair { x: i64; x: i64 } func main() {}', 'duplicate field'),
            ('struct Pair { x: i64 } func main() { let p = Pair() }', 'missing field'),
            ('struct Pair { x: i64 } func main() { let p = Pair(x: 1, x: 2) }', 'duplicate field'),
            ('struct Pair { x: i64 } func main() { let p = Pair(y: 1) }', 'has no field'),
            ('struct Pair { x: i64 } func main() { let p = Pair(x: true) }', 'expected i64'),
            ('struct Pair { x: i64 } func main() { let p = Pair(x: 1); print(p.y) }', 'has no field'),
            ('struct Pair { x: i64 } func main() { let p = Pair(x: 1); print(p == p) }', 'cannot be compared'),
            ('enum Empty {} func main() {}', 'at least one variant'),
            ('enum Kind { One; One } func main() {}', 'duplicate enum variant'),
            ('enum Kind { One } func main() { let value = Kind.Missing }', 'has no variant'),
            ('enum Kind { One } func main() { let value: i64 = Kind.One }', 'expected i64'),
            ('enum First { Value } enum Second { Value } func main() { print(First.Value == Second.Value) }', 'expected First'),
            ('func main() { match 1 { } }', 'requires an enum'),
            ('enum Kind { One; Two } func main() { match Kind.One { Kind.One => {} } }', 'non-exhaustive match'),
            ('enum Kind { One } func main() { match Kind.One { Kind.One => {}; Kind.One => {} } }', 'duplicate match arm'),
            ('enum Kind { One } func main() { match Kind.One { Kind.Missing => {} } }', 'has no variant'),
            ('enum First { Value } enum Second { Value } func main() { match First.Value { Second.Value => {} } }', 'expected enum First'),
        ]
        for source, message in cases:
            with self.subTest(source=source):
                with self.assertRaisesRegex(CompileError, message):
                    compile_source(source)

    def test_error_location(self):
        with self.assertRaises(CompileError) as caught:
            compile_source('func main() {\n    print(nope)\n}')
        self.assertEqual((caught.exception.token.line, caught.exception.token.column), (2, 11))

    def test_comments_and_optional_semicolons(self):
        compile_source('# heading\nfunc main() {\n// comment\nlet x = 1; print(x)\n}')


@unittest.skipUnless(shutil.which('cc'), 'native tests require a C compiler')
class NativeTests(unittest.TestCase):
    def run_source(self, source):
        with tempfile.TemporaryDirectory() as temp:
            cfile, binary = Path(temp) / 'test.c', Path(temp) / 'test'
            cfile.write_text(compile_source(source))
            built = subprocess.run(['cc', '-std=c11', '-pedantic-errors', '-O2', str(cfile), '-o', str(binary)], capture_output=True, text=True)
            self.assertEqual(built.returncode, 0, built.stderr)
            return subprocess.run([str(binary)], capture_output=True, text=True, timeout=5)

    def test_examples(self):
        expected = {
            'hello': 'Hello from ʃ!\n',
            'fibonacci': '0\n1\n1\n2\n3\n5\n8\n13\n21\n34\n',
            'lexer_seed': '15\n3\ntrue\n',
            'lexer_tokens': '11\n3\n1\n2\n1\n1\ntrue\n',
            'list': '3\n25\n30\n40\n',
            'token': 'true\n3\n1\n',
        }
        for name, output in expected.items():
            with self.subTest(name=name):
                result = self.run_source((ROOT / 'examples' / f'{name}.esh').read_text())
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, output)

    def test_precedence_types_and_strings(self):
        result = self.run_source('''func main() {
            print(2 + 3 * 4)
            print((2 + 3) * 4)
            print(!false && 1 < 2)
            print("ʃ is alive: %s \\\"yes\\\"")
            print("abc" == "abc")
            print("abc" != "def")
            print(-9223372036854775808)
            print(-7 / 3)
            print(-7 % 3)
        }''')
        self.assertEqual(result.stdout, '14\n20\ntrue\nʃ is alive: %s "yes"\ntrue\ntrue\n-9223372036854775808\n-2\n-1\n')
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_scopes_and_names(self):
        result = self.run_source('''func switch(int: i64) -> i64 { return int + 1 }
        func main() {
            let x = 1
            if true { let x = 2; print(x) }
            print(x)
            print(switch(3))
        }''')
        self.assertEqual(result.stdout, '2\n1\n4\n')

    def test_else_if_and_short_circuit(self):
        result = self.run_source('''func fail() -> bool { print(999); return true }
        func main() {
            print(false && fail())
            print(true || fail())
            if false { print(1) } else if true { print(2) } else { print(3) }
        }''')
        self.assertEqual(result.stdout, 'false\ntrue\n2\n')

    def test_evaluation_order_and_loop_condition(self):
        result = self.run_source('''func mark(n: i64) -> i64 { print(n); return n }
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '1\n2\n3\n3\n4\n7\n0\n10\n1\n10\n2\n')

    def test_runtime_traps(self):
        cases = [
            ('9223372036854775807 + 1', 'overflow'),
            ('-9223372036854775808 - 1', 'overflow'),
            ('9223372036854775807 * 2', 'overflow'),
            ('-9223372036854775808 * -1', 'overflow'),
            ('-9223372036854775808 / -1', 'overflow'),
            ('-(-9223372036854775808)', 'overflow'),
            ('1 / 0', 'division by zero'),
            ('1 % 0', 'division by zero'),
        ]
        for expression, message in cases:
            with self.subTest(expression=expression):
                result = self.run_source(f'func main() {{ print({expression}) }}')
                self.assertEqual(result.returncode, 1)
                self.assertIn(message, result.stderr)

    def test_string_byte_methods(self):
        result = self.run_source('''func main() {
            let text = "Aéʃ"
            print(text.len())
            print(text.byte_at(0))
            print(text.byte_at(1))
            print(text.byte_at(text.len() - 1))
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '5\n65\n195\n131\n')

        for expression in ('"x".byte_at(-1)', '"x".byte_at(1)'):
            with self.subTest(expression=expression):
                trapped = self.run_source(f'func main() {{ print({expression}) }}')
                self.assertEqual(trapped.returncode, 1)
                self.assertIn('string byte index out of bounds', trapped.stderr)

    def test_string_slice_comparison(self):
        result = self.run_source('''func main() {
            let source = "let answer"
            print(source.slice_eq(0, 3, "let"))
            print(source.slice_eq(4, 6, "answer"))
            print(source.slice_eq(4, 5, "answer"))
            print(source.slice_eq(0, 3, "func"))
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'true\ntrue\nfalse\nfalse\n')

        for expression in ('"abc".slice_eq(-1, 1, "a")',
                           '"abc".slice_eq(1, 4, "bc")'):
            with self.subTest(expression=expression):
                trapped = self.run_source(f'func main() {{ print({expression}) }}')
                self.assertEqual(trapped.returncode, 1)
                self.assertIn('string slice out of bounds', trapped.stderr)

    def test_file_read_bytes(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'source.esh'
            path.write_bytes(b'ESH\n\x00')
            result = self.run_source(f'''func main() {{
                let bytes = File.read_bytes({json.dumps(str(path))})
                print(bytes.len())
                print(bytes.get(0))
                print(bytes.get(3))
                print(bytes.get(4))
            }}''')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, '5\n69\n10\n0\n')

            missing_path = json.dumps(str(path) + '.missing')
            missing = self.run_source(f'func main() {{ let bytes = File.read_bytes({missing_path}) }}')
            self.assertEqual(missing.returncode, 1)
            self.assertIn('could not open file', missing.stderr)

    def test_byte_list_slice_comparison(self):
        result = self.run_source('''func main() {
            let mut bytes = List<i64>()
            bytes.add(108)
            bytes.add(101)
            bytes.add(116)
            print(bytes.slice_eq(0, 3, "let"))
            print(bytes.slice_eq(0, 2, "let"))
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'true\nfalse\n')

        trapped = self.run_source('func main() { let bytes = List<i64>(); print(bytes.slice_eq(1, 0, "")) }')
        self.assertEqual(trapped.returncode, 1)
        self.assertIn('byte-list slice out of bounds', trapped.stderr)

    def test_i64_list(self):
        result = self.run_source('''func main() {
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '3\n20\n25\n30\n2\n0\n')

    def test_list_runtime_traps(self):
        cases = [
            'let values = List<i64>(); print(values.get(0))',
            'let mut values = List<i64>(); values.add(1); print(values.get(-1))',
            'let mut values = List<i64>(); print(values.pop())',
        ]
        for statement in cases:
            with self.subTest(statement=statement):
                result = self.run_source(f'func main() {{ {statement} }}')
                self.assertEqual(result.returncode, 1)

    def test_struct_values(self):
        result = self.run_source('''struct Token {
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '3\n9\ntrue\n')

    def test_enum_values(self):
        result = self.run_source('''enum TokenKind {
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'true\ntrue\n4\n')

    def test_lists_of_copyable_values(self):
        result = self.run_source('''enum TokenKind { Number; Eof }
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '2\n2\ntrue\n3\n5\ntrue\nesh\n')

    def test_exhaustive_enum_match(self):
        result = self.run_source('''enum TokenKind { Identifier; Number; Eof }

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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'number\n30\n')

    def test_owned_list_moves(self):
        result = self.run_source('''func make_values() -> List<i64> {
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '7\n2\n0\n')

    def test_read_only_list_borrows(self):
        result = self.run_source('''func first(values: &List<i64>) -> i64 {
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '41\n2\n2\n')

    def test_arithmetic_edges(self):
        result = self.run_source('''func main() {
            print(-9223372036854775808 % -1)
            print(-9223372036854775808 * 1)
            print(0 * -9223372036854775808)
            print(-3 * -4)
            print(-3 * 4)
            print(3 * -4)
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '0\n-9223372036854775808\n0\n12\n-12\n-12\n')

    def test_f64_values(self):
        result = self.run_source('''struct Point { x: f64; y: f64 }
        func average(a: f64, b: f64) -> f64 { return (a + b) / 2.0 }
        func main() {
            let point = Point(x: 1.5, y: 2.5)
            print(average(point.x, point.y))
            print(-1.25 * 4.0)
            print(1.5 < 2.0)
            let mut values = List<f64>()
            values.add(3.25)
            print(values.get(0))
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '2\n-5\ntrue\n3.25\n')

    def test_print_string_interpolation(self):
        result = self.run_source('''func twice(value: i64) -> i64 { return value * 2 }
        func main() {
            let name = "ESH"
            let version = 1.5
            let ready = true
            print(f"{name} v{version}: ready={ready}; braces={{ok}}")
            print(f"math={twice(4) + 1}, query={name.starts_with(\\\"E\\\")}")
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'ESH v1.5: ready=true; braces={ok}\nmath=9, query=true\n')

    def test_string_queries_and_numeric_conversions(self):
        result = self.run_source('''func main() {
            let text = "esh language"
            print(text.starts_with("esh"))
            print(text.ends_with("language"))
            print(text.contains("lang"))
            print(text.contains("rust"))
            print(5.to_f64() / 2.0)
            print(3.9.to_i64())
            print((-3.9).to_i64())
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'true\ntrue\ntrue\nfalse\n2.5\n3\n-3\n')

        trapped = self.run_source('func main() { print(1e300.to_i64()) }')
        self.assertEqual(trapped.returncode, 1)
        self.assertIn('cannot be represented as i64', trapped.stderr)

    def test_automatic_box_memory(self):
        result = self.run_source('''struct Point { x: i64; y: i64 }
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '40\n5\n40\n')

    def test_manual_pointer_memory(self):
        result = self.run_source('''struct Node { value: i64; next: Ptr<Node> }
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '12\ntrue\n12\ntrue\n')

        trapped = self.run_source('func main() { unsafe { print(null<i64>().get(0)) } }')
        self.assertEqual(trapped.returncode, 1)
        self.assertIn('null pointer dereference', trapped.stderr)
        trapped = self.run_source('func main() { unsafe { let p = alloc<i64>(0) } }')
        self.assertEqual(trapped.returncode, 1)
        self.assertIn('allocation count must be positive', trapped.stderr)

    def test_object_oriented(self):
        result = self.run_source('''interface Shape { func area() -> i64 }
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '25\n7\n')

    def test_data_oriented(self):
        result = self.run_source('''struct Vec2 { x: i32; y: i32 }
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '60\n8\n255\n18446744073709551615\n1\n-128\n255\n3\n5\n8\n5\n')

        traps = {
            'func main() { let x: u8 = 200; print(x + 100) }': 'integer overflow',
            'func main() { let x: u32 = 0; print(x - 1) }': 'integer overflow',
            'func main() { print(300.to_u8()) }': 'cannot be represented as u8',
            'func main() { let a = [1, 2]; let i = 2; print(a[i]) }': 'array index out of bounds',
            'func main() { let x: u8 = 1; print(x << 9) }': 'shift amount out of range',
        }
        for source, message in traps.items():
            with self.subTest(source=source):
                trapped = self.run_source(source)
                self.assertEqual(trapped.returncode, 1)
                self.assertIn(message, trapped.stderr)

    def test_generics(self):
        result = self.run_source('''interface Named { func name() -> str }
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '9\n200\n2.5\none\n1\nb\n5\ncat\n')

    def test_drop_order(self):
        result = self.run_source('''struct Noisy {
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
        }''')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout,
                         'consumed\ndrop 1\ndrop 10\ndrop 11\nend\ndrop 4\ndrop 3\ndrop 2\n')

        panicked = self.run_source('func main() { panic("custom failure") }')
        self.assertEqual(panicked.returncode, 1)
        self.assertIn('custom failure', panicked.stderr)

    def test_freestanding_object(self):
        code = compile_source('''export func esh_panic(message: str) { while true {} }
        export func add_u32(a: u32, b: u32) -> u32 { return a + b }''', freestanding=True)
        self.assertNotIn('stdio.h', code)
        self.assertNotIn('int main', code)
        with tempfile.TemporaryDirectory() as temp:
            cfile, obj = Path(temp) / 'k.c', Path(temp) / 'k.o'
            cfile.write_text(code)
            built = subprocess.run(['cc', '-std=c11', '-pedantic-errors', '-ffreestanding', '-nostdlib', '-c',
                                    str(cfile), '-o', str(obj)], capture_output=True, text=True)
            self.assertEqual(built.returncode, 0, built.stderr)
        with self.assertRaisesRegex(CompileError, 'hosted build'):
            compile_source('export func f() { print(1) }', freestanding=True)

    def test_new_examples(self):
        expected = {
            'oop': 'circle area=13\nrect area=12\nana has 75\n',
            'dod': 'alive after 4 frames: 2\n51966\n190\n84696351\n',
        }
        for name, output in expected.items():
            with self.subTest(name=name):
                result = subprocess.run([sys.executable, str(ROOT / 'bootstrap/esh.py'), 'run',
                                         str(ROOT / 'examples' / f'{name}.esh')],
                                        capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, output)

    def test_memory_example(self):
        result = self.run_source((ROOT / 'examples/memory.esh').read_text())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '15\n2\n1\n0\n24\n')


class CliTests(unittest.TestCase):
    def call(self, *args):
        return subprocess.run([sys.executable, str(ROOT / 'bootstrap/esh.py'), *map(str, args)], capture_output=True, text=True, timeout=10)

    def test_check_emit_build_run(self):
        source = ROOT / 'examples/hello.esh'
        self.assertEqual(self.call('check', source).returncode, 0)
        self.assertIn('int main(int argc, char **argv)', self.call('emit-c', source).stdout)
        if not shutil.which('cc'):
            return
        with tempfile.TemporaryDirectory(prefix='esh space ') as temp:
            output = Path(temp) / 'hello world'
            built = self.call('build', source, '-o', output)
            self.assertEqual(built.returncode, 0, built.stderr)
            self.assertEqual(subprocess.check_output([str(output)], text=True), 'Hello from ʃ!\n')
        self.assertEqual(self.call('run', source).stdout, 'Hello from ʃ!\n')

    def test_source_is_not_overwritten(self):
        with tempfile.TemporaryDirectory() as temp:
            source = Path(temp) / 'input.esh'
            original = 'func main() {}'
            source.write_text(original)
            for command in ('emit-c', 'build', 'run'):
                result = self.call(command, source, '-o', source)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('overwrite', result.stderr)
                self.assertEqual(source.read_text(), original)

    def test_missing_source_and_compiler(self):
        result = self.call('check', ROOT / 'missing.esh')
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn('Traceback', result.stderr)
        result = self.call('run', ROOT / 'examples/hello.esh', '--cc', '/no/such/cc')
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn('Traceback', result.stderr)

    def test_java_style_packages(self):
        result = self.call('run', ROOT / 'examples/packages/app/Main.esh')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '7\n65\n')
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'a').mkdir()
            (root / 'b').mkdir()
            (root / 'a' / 'Thing.esh').write_text('package a\nfunc value() -> i64 { return 1 }\n')
            (root / 'b' / 'Thing.esh').write_text('package b\nfunc value() -> i64 { return 2 }\n')
            main = root / 'main.esh'
            main.write_text('import a.*\nimport b.*\nfunc main() { print(value()) }\n')
            ambiguous = self.call('check', main)
            self.assertNotEqual(ambiguous.returncode, 0)
            self.assertIn('ambiguous', ambiguous.stderr)
            main.write_text('import a.*\nimport b.value\nfunc main() { print(value()) }\n')
            explicit = self.call('run', main)
            self.assertEqual(explicit.stdout, '2\n', explicit.stderr)
            (root / 'b' / 'Wrong.esh').write_text('package c\nfunc other() {}\n')
            wrong = self.call('check', main)
            self.assertIn('declares package', wrong.stderr)

    def test_std_library(self):
        with tempfile.TemporaryDirectory() as temp:
            source = Path(temp) / 'std_use.esh'
            source.write_text('''import std.math.*
import std.text.*
import std.bits.*
import std.mem.*
func main() {
    print(sqrt(81.0))
    print(is_alpha(65) && !is_digit(65))
    print(digit_value(102))
    print(count_ones(0xF0F0))
    print(align_up(4097, 4096))
    unsafe {
        let a = alloc<u8>(3)
        let b = alloc<u8>(3)
        fill(a, 9, 3)
        copy(b, a, 3)
        print(equal(a, b, 3))
        free(a)
        free(b)
    }
}
''')
            result = self.call('run', source)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, '9\ntrue\n15\n8\n8192\ntrue\n')

    def test_std_collections(self):
        with tempfile.TemporaryDirectory() as temp:
            source = Path(temp) / 'collections.esh'
            source.write_text('''import std.collections.*
func main() {
    let mut ages = HashMap<str, i64>.new()
    ages.set("ana", 31)
    ages.set("ana", 32)
    ages.set("bo", 25)
    print(ages.get_or("ana", 0))
    print(ages.contains("zed"))
    let mut squares = HashMap<i64, i64>.new()
    for i in 0..500 { squares.set(i, i * i) }
    print(squares.get_or(499, 0))
    print(squares.len())
    let mut queue = Queue<i64>.new()
    for i in 0..20 { queue.push(i) }
    print(queue.pop())
    print(queue.len())
    let mut stack = Stack<str>.new()
    stack.push("top")
    print(stack.peek())
    let mut empty = Queue<i64>.new()
    print(empty.pop())
}
''')
            result = self.call('run', source)
            self.assertEqual(result.stdout, '32\nfalse\n249001\n500\n0\n19\ntop\n')
            self.assertIn('queue is empty', result.stderr)

    def test_std_ui_widgets_and_screenshot(self):
        with tempfile.TemporaryDirectory() as temp:
            source = Path(temp) / 'ui_test.esh'
            source.write_text('''import std.ui.*
import std.ui.image.*
func main() {
    let mut ui = Ui.new(300, 200)
    ui.begin(Input.none())
    print(ui.button("Go"))
    ui.begin(Input.click(20, 20))
    print(ui.button("Go"))
    ui.begin(Input.click(20, 20))
    print(ui.checkbox("Check", false))
    ui.begin(Input.click(16 + 134, 40))
    let value = ui.slider("Level", 0.0, 0.0, 100.0)
    print(value > 45.0 && value < 55.0)
    print(ui.canvas.get(0, 0) == ui.theme.background)
    ui.canvas.fill_rect(5, 5, 2, 2, rgb(255, 0, 0))
    print(ui.canvas.get(6, 6) == 0xFFFF0000)
    save_bmp(&ui.canvas, "shot.bmp")
    save_ppm(&ui.canvas, "shot.ppm")
}
''')
            result = subprocess.run([sys.executable, str(ROOT / 'bootstrap/esh.py'), 'run', str(source)],
                                    capture_output=True, text=True, timeout=60, cwd=temp)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, 'false\ntrue\ntrue\ntrue\ntrue\ntrue\n')
            bmp = (Path(temp) / 'shot.bmp').read_bytes()
            self.assertEqual(bmp[:2], b'BM')
            self.assertEqual(int.from_bytes(bmp[18:22], 'little'), 300)
            self.assertEqual(len(bmp), 54 + 300 * 3 * 200)
            self.assertTrue((Path(temp) / 'shot.ppm').read_bytes().startswith(b'P6\n300 200\n255\n'))

    def test_std_ui_freestanding(self):
        code = compile_source('''import std.ui.*
export func esh_alloc_bytes(size: usize) -> Ptr<u8> { return null<u8>() }
export func esh_realloc_bytes(memory: Ptr<u8>, size: usize) -> Ptr<u8> { return null<u8>() }
export func esh_free_bytes(memory: Ptr<u8>) {}
export func draw(framebuffer: Ptr<u32>) {
    let mut canvas = Canvas.wrap(framebuffer, 640, 480)
    let font = Font.default()
    canvas.clear(rgb(0, 0, 64))
    canvas.text(&font, 10, 10, "kernel ui", rgb(255, 255, 255), 2)
}''', freestanding=True)
        with tempfile.TemporaryDirectory() as temp:
            cfile = Path(temp) / 'ui.c'
            cfile.write_text(code)
            built = subprocess.run(['cc', '-std=c11', '-ffreestanding', '-nostdlib', '-c', str(cfile),
                                    '-o', str(Path(temp) / 'ui.o')], capture_output=True, text=True)
            self.assertEqual(built.returncode, 0, built.stderr)

    @unittest.skipUnless(subprocess.run(['pkg-config', '--exists', 'sdl2'], capture_output=True).returncode == 0
                         if shutil.which('pkg-config') else False, 'SDL2 not installed')
    def test_std_ui_window_headless(self):
        self.assertEqual(self.call('check', ROOT / 'examples/ui/demo.esh').returncode, 0)
        with tempfile.TemporaryDirectory() as temp:
            source = Path(temp) / 'window_test.esh'
            source.write_text('''import std.ui.*
import std.ui.window.Window
func main() {
    let mut window = Window.open("test", 160, 120)
    let mut ui = Ui.new(160, 120)
    for frame in 0..3 {
        window.poll()
        ui.begin(window.input())
        ui.label("hi")
        window.present(&ui.canvas)
    }
    print("ok")
}
''')
            env = dict(__import__('os').environ, SDL_VIDEODRIVER='dummy')
            result = subprocess.run([sys.executable, str(ROOT / 'bootstrap/esh.py'), 'run', str(source)],
                                    capture_output=True, text=True, timeout=60, env=env)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, 'ok\n')

    def test_freestanding_kernel_example(self):
        if not shutil.which('cc'):
            return
        with tempfile.TemporaryDirectory() as temp:
            obj = Path(temp) / 'kernel.o'
            built = self.call('build', ROOT / 'examples/kernel/kernel.esh', '--freestanding', '-o', obj)
            self.assertEqual(built.returncode, 0, built.stderr)
            self.assertTrue(obj.exists())
        refused = self.call('run', ROOT / 'examples/kernel/kernel.esh', '--freestanding')
        self.assertNotEqual(refused.returncode, 0)

    def test_local_imports(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'math.esh').write_text(
                'func twice(value: f64) -> f64 { return value * 2.0 }\n')
            source = root / 'main.esh'
            source.write_text('import "math.esh"\nfunc main() { print(twice(2.5)) }\n')
            result = self.call('run', source)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, '5\n')

            (root / 'math.esh').write_text('func broken() -> f64 { return nope }\n')
            error = self.call('check', source)
            self.assertNotEqual(error.returncode, 0)
            self.assertIn(str(root / 'math.esh'), error.stderr)
            self.assertIn('unknown variable', error.stderr)
            (root / 'math.esh').write_text(
                'func twice(value: f64) -> f64 { return value * 2.0 }\n')

            (root / 'a.esh').write_text('import "b.esh"\n')
            (root / 'b.esh').write_text('import "a.esh"\n')
            source.write_text('import "a.esh"\nfunc main() {}\n')
            cycle = self.call('check', source)
            self.assertNotEqual(cycle.returncode, 0)
            self.assertIn('import cycle', cycle.stderr)


if __name__ == '__main__':
    unittest.main()
