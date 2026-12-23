"""Standard library corpus: each tests/std/<name>.esh must print <name>.out."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CORPUS = ROOT / 'tests' / 'std'


class StdCorpusTests(unittest.TestCase):
    def test_corpus(self):
        programs = sorted(CORPUS.glob('*.esh'))
        self.assertTrue(programs, 'no std corpus programs found')
        with tempfile.TemporaryDirectory() as temp:
            for program in programs:
                with self.subTest(program=program.name):
                    executable = Path(temp) / program.stem
                    built = subprocess.run(
                        [sys.executable, str(ROOT / 'bootstrap' / 'esh.py'), 'build',
                         str(program), '-o', str(executable)],
                        capture_output=True, text=True, timeout=120)
                    self.assertEqual(built.returncode, 0, built.stderr)
                    run = subprocess.run([str(executable)], capture_output=True, text=True,
                                         timeout=60, cwd=temp)
                    self.assertEqual(run.returncode, 0, run.stderr)
                    expected = program.with_suffix('.out').read_text(encoding='utf-8')
                    self.assertEqual(run.stdout, expected)


if __name__ == '__main__':
    unittest.main()
