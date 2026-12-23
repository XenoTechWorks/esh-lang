"""Standard library corpus: each tests/std/<name>.esh must print <name>.out."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CORPUS = ROOT / 'tests' / 'std'
# Programs that need arguments, input, or a POSIX shell; tested separately.
INTERACTIVE = {'io_env'}


def build(program, output):
    return subprocess.run([sys.executable, str(ROOT / 'bootstrap' / 'esh.py'), 'build',
                           str(program), '-o', str(output)],
                          capture_output=True, text=True, timeout=120)


class StdCorpusTests(unittest.TestCase):
    def test_corpus(self):
        programs = sorted(path for path in CORPUS.glob('*.esh') if path.stem not in INTERACTIVE)
        self.assertTrue(programs, 'no std corpus programs found')
        with tempfile.TemporaryDirectory() as temp:
            for program in programs:
                with self.subTest(program=program.name):
                    executable = Path(temp) / program.stem
                    built = build(program, executable)
                    self.assertEqual(built.returncode, 0, built.stderr)
                    run = subprocess.run([str(executable)], capture_output=True, text=True,
                                         timeout=60, cwd=temp)
                    self.assertEqual(run.returncode, 0, run.stderr)
                    expected = program.with_suffix('.out').read_text(encoding='utf-8')
                    self.assertEqual(run.stdout, expected)


    @unittest.skipUnless(os.name == 'posix', 'uses a POSIX shell')
    def test_io_env_process(self):
        with tempfile.TemporaryDirectory() as temp:
            executable = Path(temp) / 'io_env'
            built = build(CORPUS / 'io_env.esh', executable)
            self.assertEqual(built.returncode, 0, built.stderr)
            env = dict(os.environ, ESH_TEST_VAR='set value')
            env.pop('ESH_TEST_MISSING', None)
            run = subprocess.run([str(executable), '--name', 'ada', '--mode=fast', '-v'],
                                 input='first\r\nsecond\n\nlast', capture_output=True,
                                 text=True, timeout=60, env=env, cwd=temp)
            self.assertEqual(run.returncode, 0, run.stderr)
            expected = (CORPUS / 'io_env.out').read_text(encoding='utf-8')
            self.assertEqual(run.stdout, expected)


if __name__ == '__main__':
    unittest.main()
