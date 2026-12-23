"""Exercise installation without changing the user's shell configuration."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


@unittest.skipUnless(os.name == 'posix', 'POSIX installer')
class InstallerTests(unittest.TestCase):
    def test_install_activation_and_reinstall(self):
        root = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as temporary:
            home = Path(temporary) / "home with 'quotes' $dollars"
            home.mkdir()
            (home / '.bash_profile').write_text('# existing config\n')
            env = dict(os.environ, HOME=str(home), ESH_HOME=str(home / 'tool chain'))
            env.pop('ESH_REPO', None)
            for _ in range(2):
                result = subprocess.run([str(root / 'install.sh')], env=env,
                                        capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            for name in ('.profile', '.bashrc', '.zshrc', '.bash_profile'):
                profile = home / name
                self.assertEqual(profile.read_text().count('# esh toolchain'), 1)
                result = subprocess.run(['sh', '-c', '. "$1"; . "$1"; esh --version',
                                         'sh', str(profile)], env=env, cwd=temporary,
                                        capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertTrue(result.stdout.startswith('esh '))

    @unittest.skipUnless(shutil.which('fish'), 'needs Fish')
    def test_fish_startup_and_activation(self):
        root = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as temporary:
            home = Path(temporary) / "fish 'home' $test"
            home.mkdir()
            config = home / 'custom config'
            env = dict(os.environ, HOME=str(home), ESH_HOME=str(home / '.esh'),
                       XDG_CONFIG_HOME=str(config), SHELL=shutil.which('fish'))
            env.pop('ESH_REPO', None)
            for _ in range(2):
                result = subprocess.run([str(root / 'install.sh')], env=env,
                                        capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr)
            activation = next(line.strip() for line in result.stdout.splitlines()
                              if line.startswith('  source '))
            # Current-shell activation works even without startup files.
            for command, options in ((activation + '; ' + activation + '; esh --version', ['--no-config']),
                                     ('esh --version', [])):
                result = subprocess.run(['fish', *options, '-c', command], env=env,
                                        cwd=temporary, capture_output=True, text=True,
                                        timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertTrue(result.stdout.startswith('esh '))
            self.assertEqual((config / 'fish/conf.d/esh.fish').read_text().count('source '), 1)
            if shutil.which('bash'):
                result = subprocess.run(['bash', '-ic', 'esh --version'], env=env,
                                        cwd=temporary, capture_output=True, text=True,
                                        timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertTrue(result.stdout.startswith('esh '))
