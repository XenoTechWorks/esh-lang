"""Front-end rejection tests and native executable integration tests."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'bootstrap'))
from esh import CompileError, compile_source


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
            ('func main() { print("bad\\q") }', 'invalid string escape'),
            ('func main() { print("\\u0000") }', 'NUL'),
            ('func main() { print("\\ud800") }', 'surrogate'),
            ('func main() { print("unterminated) }', 'unterminated string'),
            ('func main() {', 'closing brace'),
            ('import std.collections\nfunc main() {}', 'packages are not implemented'),
            ('func main() { let x: i32 = 1 }', 'unsupported type'),
            ('func main() { print(1.len()) }', 'type i64 has no method'),
            ('func main() { print("a".missing()) }', 'type str has no method'),
            ('func main() { print("a".len(1)) }', 'len expects 0'),
            ('func main() { print("a".byte_at()) }', 'byte_at expects 1'),
            ('func main() { print("a".byte_at(true)) }', 'expected i64'),
            ('func main() { let values = List<List<i64>>() }', 'unsupported list element'),
            ('func main() { let values = List<void>() }', 'unsupported list element'),
            ('func main() { let values = List<Missing>() }', 'unsupported list element'),
            ('func main() { let values = List<i64>(); print(values.add(1)) }', 'requires a mutable list'),
            ('func main() { let mut values = List<i64>(); values.missing() }', 'has no method'),
            ('func main() { let mut values = List<i64>(); values.add() }', 'add expects 1'),
            ('func main() { let mut values = List<i64>(); values.add(true) }', 'expected i64'),
            ('func main() { let first = List<i64>(); let second = first }', 'owned values cannot be copied'),
            ('func main() { let mut values = List<i64>(); values = List<i64>() }', 'cannot be reassigned'),
            ('func take(values: List<i64>) {} func main() {}', 'require borrowing support'),
            ('struct Bad { value: List<i64> } func main() {}', 'support only'),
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


class CliTests(unittest.TestCase):
    def call(self, *args):
        return subprocess.run([sys.executable, str(ROOT / 'bootstrap/esh.py'), *map(str, args)], capture_output=True, text=True, timeout=10)

    def test_check_emit_build_run(self):
        source = ROOT / 'examples/hello.esh'
        self.assertEqual(self.call('check', source).returncode, 0)
        self.assertIn('int main(void)', self.call('emit-c', source).stdout)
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


if __name__ == '__main__':
    unittest.main()
