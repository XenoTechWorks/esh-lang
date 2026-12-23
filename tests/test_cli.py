"""Tests for the `esh` toolchain command (cli/esh_cli.py)."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / 'cli' / 'esh_cli.py'


def esh(*args, cwd, home=None):
    env = dict(__import__('os').environ)
    if home is not None:
        env['ESH_HOME'] = str(home)
    return subprocess.run([sys.executable, str(CLI), *map(str, args)], cwd=cwd, env=env,
                          capture_output=True, text=True, timeout=120)


def git(*args, cwd):
    subprocess.run(['git', '-c', 'user.name=t', '-c', 'user.email=t@example.com', *args],
                   cwd=cwd, check=True, capture_output=True)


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
        self.assertIn(f'hello@0.1.0\n  {project}', run.stderr)
        self.assertIn('debug / no optimization, debug symbols', run.stderr)
        self.assertRegex(run.stderr, r'-- build completed in \d+\.\d{2} seconds --')
        self.assertRegex(run.stderr, r'\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2} .+')
        self.assertIn('-- output --', run.stderr)
        self.assertRegex(run.stderr, r'-- program finished / \d+\.\d{2} seconds --')
        suffix = '.exe' if sys.platform == 'win32' else ''
        self.assertIn(f'launch  target/debug/hello{suffix}', run.stderr)
        release = esh('build', '--release', cwd=project)
        self.assertEqual(release.returncode, 0, release.stderr)
        self.assertIn('release / optimized', release.stderr)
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
        failed_build = esh('build', cwd=project)
        self.assertNotEqual(failed_build.returncode, 0)
        self.assertNotIn('build completed', failed_build.stderr)

    def test_build_project_folder(self):
        self.assertEqual(esh('new', 'app', cwd=self.dir).returncode, 0)
        project = self.dir / 'app'
        for options, profile in (([], 'debug'), (['--release'], 'release')):
            result = esh('build', *options, 'app', cwd=self.dir)
            self.assertEqual(result.returncode, 0, result.stderr)
            suffix = '.exe' if sys.platform == 'win32' else ''
            executable = project / 'target' / profile / ('app' + suffix)
            self.assertTrue(executable.is_file())
            run = subprocess.run([str(executable)], capture_output=True, text=True)
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(run.stdout, 'Hello from app!\n')
        self.assertFalse((self.dir / 'target').exists())
        nested = project / 'src'
        self.assertEqual(esh('build', cwd=nested).returncode, 0)
        missing = esh('build', 'missing', cwd=self.dir)
        self.assertNotEqual(missing.returncode, 0)
        self.assertIn('build path not found', missing.stderr)
        empty = project / 'empty'
        empty.mkdir()
        invalid = esh('build', empty, cwd=self.dir)
        self.assertNotEqual(invalid.returncode, 0)
        self.assertIn('no esh.toml', invalid.stderr)
        self.assertNotEqual(esh('build', 'app', '-o', 'app.exe', cwd=self.dir).returncode, 0)
        run = esh('run', 'app', cwd=self.dir)
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(run.stdout, 'Hello from app!\n')
        missing_file = esh('run', 'missing.esh', cwd=self.dir)
        self.assertNotEqual(missing_file.returncode, 0)
        self.assertIn('file not found', missing_file.stderr)
        self.assertNotIn('Errno', missing_file.stderr)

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

    @unittest.skipUnless(shutil.which('git'), 'needs git')
    def test_git_dependencies_and_lock(self):
        home = self.dir / 'home'
        esh('new', 'shapes', '--lib', cwd=self.dir)
        library = self.dir / 'shapes'
        source = library / 'src' / 'shapes' / 'shapes.esh'
        git('init', '-q', cwd=library)
        git('add', '-A', cwd=library)
        git('commit', '-qm', 'one', cwd=library)
        git('tag', 'v1.0', cwd=library)
        source.write_text(source.read_text().replace('Hello from', 'Hi from'))
        git('commit', '-qam', 'two', cwd=library)

        esh('new', 'app', cwd=self.dir)
        project = self.dir / 'app'
        (project / 'src' / 'main.esh').write_text('import shapes.greeting\nfunc main() { print(greeting()) }\n')
        url = library.as_uri()
        added = esh('add', 'shapes', 'github:nobody/x', cwd=project, home=home)
        self.assertNotEqual(added.returncode, 0)
        self.assertNotIn('shapes', (project / 'esh.toml').read_text().split('[dependencies]')[1].split('#')[0])

        manifest = project / 'esh.toml'
        manifest.write_text(manifest.read_text().replace(
            '[dependencies]', f'[dependencies]\nshapes = {{ git = "{url}", tag = "v1.0" }}'))
        pinned = esh('run', cwd=project, home=home)
        self.assertEqual(pinned.stdout, 'Hello from shapes!\n', pinned.stderr)
        lock = (project / 'esh.lock').read_text()
        self.assertIn('ref = "v1.0"', lock)

        manifest.write_text(manifest.read_text().replace(', tag = "v1.0"', ''))
        latest = esh('run', cwd=project, home=home)
        self.assertEqual(latest.stdout, 'Hi from shapes!\n', latest.stderr)
        self.assertEqual(esh('fetch', '--update', cwd=project, home=home).returncode, 0)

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
        self.assertIn(f'script\n  {script}', result.stderr)
        self.assertIn('-- output --', result.stderr)
        self.assertNotEqual(esh('build', cwd=self.dir).returncode, 0)

    def test_std_and_doctor(self):
        listing = esh('std', cwd=self.dir)
        self.assertIn('std.collections', listing.stdout)
        self.assertIn('std.ui', listing.stdout)
        doctor = esh('doctor', cwd=self.dir)
        self.assertIn('C compiler', doctor.stdout)

    def test_welcome(self):
        result = esh(cwd=self.dir)
        self.assertEqual(result.returncode, 0)
        self.assertIn('E S H', result.stdout)
        self.assertIn('esh new hello', result.stdout)
        self.assertIn('esh run', result.stdout)
        self.assertNotIn('\033[', result.stdout)


if __name__ == '__main__':
    unittest.main()
