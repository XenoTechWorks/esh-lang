"""Tests for the `esh` toolchain command (cli/esh_cli.py)."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / 'cli' / 'esh_cli.py'


def esh(*args, cwd):
    return subprocess.run([sys.executable, str(CLI), *map(str, args)], cwd=cwd,
                          capture_output=True, text=True, timeout=120)


@unittest.skipUnless(shutil.which('cc') or shutil.which('clang') or shutil.which('gcc'), 'needs a C compiler')
class CliTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.dir = Path(self.temp.name)

    def tearDown(self):
        self.temp.cleanup()

    def test_version(self):
        result = esh('--version', cwd=self.dir)
        self.assertEqual(result.returncode, 0)
        self.assertTrue(result.stdout.startswith('esh 0.1.0'))

    def test_new_check_build_run_test_clean(self):
        self.assertEqual(esh('new', 'hello', cwd=self.dir).returncode, 0)
        project = self.dir / 'hello'
        self.assertTrue((project / 'esh.toml').exists())
        self.assertEqual(esh('check', cwd=project).returncode, 0)
        run = esh('run', cwd=project)
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(run.stdout, 'Hello from hello!\n')
        release = esh('build', '--release', cwd=project)
        self.assertEqual(release.returncode, 0, release.stderr)
        self.assertTrue(any((project / 'target' / 'release').glob('hello*')))
        tested = esh('test', cwd=project)
        self.assertEqual(tested.returncode, 0, tested.stdout + tested.stderr)
        self.assertIn('1 passed; 0 failed', tested.stdout)
        (project / 'tests' / 'broken.esh').write_text('func main() { print(3) }\n')
        (project / 'tests' / 'broken.out').write_text('4\n')
        failed = esh('test', cwd=project)
        self.assertEqual(failed.returncode, 1)
        self.assertIn('1 passed; 1 failed', failed.stdout)
        self.assertEqual(esh('clean', cwd=project).returncode, 0)
        self.assertFalse((project / 'target').exists())
        self.assertNotEqual(esh('new', 'hello', cwd=self.dir).returncode, 0)

    def test_errors_are_reported_with_location(self):
        esh('new', 'app', cwd=self.dir)
        project = self.dir / 'app'
        (project / 'src' / 'main.esh').write_text('func main() {\n    let x: u8 = 300\n}\n')
        result = esh('check', cwd=project)
        self.assertEqual(result.returncode, 1)
        self.assertIn('integer literal exceeds u8 range', result.stderr)
        self.assertIn('main.esh:2:17', result.stderr)
        self.assertNotIn('Traceback', result.stderr)

    def test_library_dependency(self):
        self.assertEqual(esh('new', 'shapes', '--lib', cwd=self.dir).returncode, 0)
        self.assertEqual(esh('check', cwd=self.dir / 'shapes').returncode, 0)
        esh('new', 'app', cwd=self.dir)
        project = self.dir / 'app'
        with open(project / 'esh.toml', 'a') as manifest:
            manifest.write('shapes = "../shapes"\n')
        (project / 'src' / 'main.esh').write_text('import shapes.greeting\nfunc main() { print(greeting()) }\n')
        result = esh('run', cwd=project)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'Hello from shapes!\n')
        self.assertEqual(esh('check', project / 'src' / 'main.esh', cwd=self.dir).returncode, 0)

    def test_templates_and_single_files(self):
        self.assertEqual(esh('new', 'desk', '--gui', cwd=self.dir).returncode, 0)
        self.assertEqual(esh('check', cwd=self.dir / 'desk').returncode, 0)
        self.assertEqual(esh('new', 'kern', '--kernel', cwd=self.dir).returncode, 0)
        built = esh('build', cwd=self.dir / 'kern')
        self.assertEqual(built.returncode, 0, built.stderr)
        self.assertTrue((self.dir / 'kern' / 'target' / 'debug' / 'kern.o').exists())
        self.assertNotEqual(esh('run', cwd=self.dir / 'kern').returncode, 0)
        script = self.dir / 'script.esh'
        script.write_text('func main() { print(40 + 2) }\n')
        result = esh('run', script, cwd=self.dir)
        self.assertEqual(result.stdout, '42\n', result.stderr)
        self.assertNotEqual(esh('build', cwd=self.dir).returncode, 0)

    def test_std_and_doctor(self):
        listing = esh('std', cwd=self.dir)
        self.assertIn('std.collections', listing.stdout)
        self.assertIn('std.ui', listing.stdout)
        doctor = esh('doctor', cwd=self.dir)
        self.assertIn('C compiler', doctor.stdout)


if __name__ == '__main__':
    unittest.main()
