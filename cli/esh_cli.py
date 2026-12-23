#!/usr/bin/env python3
"""`esh` — the ʃ# toolchain manager and build tool (like cargo).

Runs on Linux, macOS, and Windows with Python 3.10+ and a C compiler
(GCC or Clang; on Windows use Clang or MinGW-w64 GCC).
"""
from __future__ import annotations

import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import platform
import re
import shutil
import shlex
import subprocess
import sys
import time

TOOLCHAIN_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(TOOLCHAIN_ROOT / 'bootstrap'))
import esh as compiler  # noqa: E402  (the stage-zero compiler module)

MANIFEST = 'esh.toml'
IS_WINDOWS = os.name == 'nt'
EXE = '.exe' if IS_WINDOWS else ''


# ----- output ---------------------------------------------------------------

def use_color(stream):
    if os.environ.get('NO_COLOR') or not hasattr(stream, 'isatty') or not stream.isatty():
        return False
    if IS_WINDOWS:
        os.system('')  # enables ANSI escape handling in Windows consoles
    return True


def paint(text, code, stream=sys.stderr):
    return f'\033[{code}m{text}\033[0m' if use_color(stream) else text


def status(verb, message):
    """ESH status line, kept separate from program output."""
    label = f'esh/{verb.lower()}'
    print(f'{paint(f"[{label}]", "1;36")} {message}', file=sys.stderr)


def finished_build(started):
    elapsed = time.perf_counter() - started
    print(paint(f'  -- build completed in {elapsed:.2f} seconds --', '1;32'),
          file=sys.stderr, flush=True)


def build_header(name, location, release):
    timestamp = datetime.now().astimezone().strftime('%Y-%m-%d %H:%M:%S %Z')
    mode = 'release / optimized' if release else 'debug / no optimization, debug symbols'
    print(paint(f'\n  {name}', '1;36'), file=sys.stderr)
    print(f'  {location}', file=sys.stderr)
    print(paint(f'  {mode}\n  {timestamp}', '2'), file=sys.stderr, flush=True)


def print_welcome(parser):
    print(paint('\n  E S H', '1;36', sys.stdout))
    print('  A small language. Native power.\n')
    print('  START       esh new hello     Create your next project')
    print('  DEVELOP     esh check         Catch errors early')
    print('              esh run           Build and launch')
    print('              esh test          Run your tests')
    print('  SHIP        esh build -r      Build with optimization')
    print('  TOOLCHAIN   esh doctor        Check your setup\n')
    print('  Try: esh new hello && cd hello && esh run\n')
    parser.print_help()


def error(message):
    print(f'{paint("error", "1;31")}: {message}', file=sys.stderr)


def warning(message):
    print(f'{paint("warning", "1;33")}: {message}', file=sys.stderr)


class CliError(Exception):
    pass


# ----- manifest -------------------------------------------------------------

def parse_toml(text, source):
    """Parse esh.toml. Uses tomllib when available, else a small TOML subset."""
    try:
        import tomllib
        try:
            return tomllib.loads(text)
        except tomllib.TOMLDecodeError as problem:
            raise CliError(f'{source}: {problem}') from None
    except ImportError:
        pass
    data, table = {}, None
    for number, raw in enumerate(text.splitlines(), 1):
        line = raw.split('#', 1)[0].strip() if '"' not in raw else raw.strip()
        if not line or line.startswith('#'):
            continue
        header = re.fullmatch(r'\[([A-Za-z0-9_.-]+)\]', line)
        if header:
            table = data.setdefault(header.group(1), {})
            continue
        pair = re.fullmatch(r'([A-Za-z0-9_-]+)\s*=\s*(.+)', line)
        if not pair or table is None:
            raise CliError(f'{source}:{number}: unsupported line {raw!r}')
        value = pair.group(2).strip()
        if value in ('true', 'false'):
            table[pair.group(1)] = value == 'true'
        else:
            try:
                table[pair.group(1)] = json.loads(value)
            except ValueError:
                raise CliError(f'{source}:{number}: unsupported value {value!r}') from None
    return data


class Project:
    def __init__(self, root: Path):
        self.root = root
        manifest_path = root / MANIFEST
        data = parse_toml(manifest_path.read_text(encoding='utf-8'), manifest_path)
        package = data.get('package', {})
        build = data.get('build', {})
        self.name = package.get('name') or root.name
        if not re.fullmatch(r'[A-Za-z_][A-Za-z0-9_-]*', self.name):
            raise CliError(f'{MANIFEST}: invalid package name {self.name!r}')
        self.version = str(package.get('version', '0.1.0'))
        self.kind = package.get('kind', 'bin')
        if self.kind not in ('bin', 'lib'):
            raise CliError(f'{MANIFEST}: package kind must be "bin" or "lib"')
        default_entry = 'src/main.esh' if self.kind == 'bin' else None
        entry = package.get('entry', default_entry)
        self.entry = root / entry if entry else None
        self.freestanding = bool(build.get('freestanding', False))
        self.cflags = list(build.get('cflags', []))
        self.links = list(build.get('links', []))
        self.own_paths = [root / 'src'] + [root / path for path in build.get('paths', [])]
        self.dependencies = {name: parse_dependency(name, spec) for name, spec
                             in data.get('dependencies', {}).items()}
        self._paths = None

    @property
    def paths(self):
        """Package roots: this project plus all dependencies (fetched on demand)."""
        if self._paths is None:
            self._paths = resolve_dependencies(self)
        return self._paths

    @property
    def target(self):
        return self.root / 'target'

    def sources(self):
        return sorted((self.root / 'src').rglob('*.esh'))


# ----- dependencies (local paths and git/GitHub) ------------------------------

LOCKFILE = 'esh.lock'


def esh_home():
    return Path(os.environ.get('ESH_HOME', Path.home() / '.esh'))


def parse_dependency(name, spec):
    """Normalize a [dependencies] entry.

    "../shapes"                        local path
    "github:user/repo" / "...@v1.2"    GitHub repository at a tag, branch, or commit
    { git = "<url>", tag/branch/rev = "..." }   any git repository
    { path = "../shapes" }
    """
    if isinstance(spec, str):
        if spec.startswith('github:'):
            target, _, ref = spec[len('github:'):].partition('@')
            if not re.fullmatch(r'[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+', target):
                raise CliError(f'dependency {name!r}: expected github:owner/repo[@ref], found {spec!r}')
            return {'kind': 'git', 'url': f'https://github.com/{target}.git', 'ref': ref or None}
        return {'kind': 'path', 'path': spec}
    if isinstance(spec, dict):
        if 'path' in spec:
            return {'kind': 'path', 'path': spec['path']}
        url = spec.get('git')
        if 'github' in spec:
            url = f'https://github.com/{spec["github"]}.git'
        if url:
            refs = [spec[key] for key in ('tag', 'branch', 'rev') if key in spec]
            if len(refs) > 1:
                raise CliError(f'dependency {name!r}: use only one of tag, branch, or rev')
            return {'kind': 'git', 'url': url, 'ref': refs[0] if refs else None}
    raise CliError(f'dependency {name!r}: use a path, "github:owner/repo@ref", or {{ git = "<url>" }}')


def run_git(*arguments, cwd=None):
    if not shutil.which('git'):
        raise CliError('git is required for git dependencies')
    result = subprocess.run(['git', *arguments], cwd=cwd, capture_output=True, text=True)
    if result.returncode:
        raise CliError(f'git {" ".join(arguments)} failed: {result.stderr.strip()}')
    return result.stdout.strip()


def read_lock(project):
    path = project.root / LOCKFILE
    if not path.exists():
        return {}
    return parse_toml(path.read_text(encoding='utf-8'), path)


def write_lock(project, entries):
    lines = ['# Generated by esh. Pins git dependencies to exact commits; commit this file.', '']
    for name in sorted(entries):
        entry = entries[name]
        lines += [f'[{name}]', f'url = {json.dumps(entry["url"])}',
                  f'ref = {json.dumps(entry["ref"] or "")}', f'commit = {json.dumps(entry["commit"])}', '']
    text = '\n'.join(lines)
    path = project.root / LOCKFILE
    if not path.exists() or path.read_text(encoding='utf-8') != text:
        path.write_text(text, encoding='utf-8')


def fetch_git(name, dependency, locked, update):
    """Check out a git dependency into the shared cache; return (directory, commit)."""
    import hashlib
    url, ref = dependency['url'], dependency['ref']
    key = hashlib.sha1(url.encode()).hexdigest()[:12]
    cache = esh_home() / 'git' / f'{re.sub(r"[^A-Za-z0-9_.-]", "_", name)}-{key}'
    pinned = (locked or {}).get('commit') if not update and locked and locked.get('url') == url \
        and (locked.get('ref') or None) == ref else None
    if not (cache / '.git').exists():
        status('Cloning', f'{name} ({url})')
        cache.parent.mkdir(parents=True, exist_ok=True)
        run_git('clone', '--quiet', url, str(cache))
    elif pinned:
        if subprocess.run(['git', 'cat-file', '-e', f'{pinned}^{{commit}}'], cwd=cache,
                          capture_output=True).returncode != 0:
            run_git('fetch', '--quiet', '--tags', 'origin', cwd=cache)
    else:
        status('Fetching', f'{name} ({url})')
        run_git('fetch', '--quiet', '--tags', '--force', 'origin', cwd=cache)
    if pinned:
        commit = pinned
    elif ref is None:
        commit = run_git('rev-parse', 'origin/HEAD', cwd=cache)
    else:
        commit = None
        for candidate in (f'refs/tags/{ref}', f'origin/{ref}', ref):
            result = subprocess.run(['git', 'rev-parse', '--verify', '--quiet', f'{candidate}^{{commit}}'],
                                    cwd=cache, capture_output=True, text=True)
            if result.returncode == 0:
                commit = result.stdout.strip()
                break
        if commit is None:
            raise CliError(f'dependency {name!r}: no tag, branch, or commit named {ref!r} in {url}')
    current = run_git('rev-parse', 'HEAD', cwd=cache)
    if current != commit:
        run_git('checkout', '--quiet', '--detach', commit, cwd=cache)
    return cache, commit


def resolve_dependencies(project, update=False):
    """Return package roots for the project and every transitive dependency."""
    lock = read_lock(project)
    entries = {}
    paths = list(project.own_paths)
    seen = {project.root.resolve()}

    def visit(owner):
        for name, dependency in owner.dependencies.items():
            if dependency['kind'] == 'path':
                directory = (owner.root / dependency['path']).resolve()
            else:
                directory, commit = fetch_git(name, dependency, lock.get(name), update)
                entries[name] = {'url': dependency['url'], 'ref': dependency['ref'], 'commit': commit}
            if not (directory / MANIFEST).exists():
                raise CliError(f'dependency {name!r}: no {MANIFEST} in {directory}')
            if directory in seen:
                continue
            seen.add(directory)
            child = Project(directory)
            for path in child.own_paths:
                if path not in paths:
                    paths.append(path)
            visit(child)

    visit(project)
    if entries or (project.root / LOCKFILE).exists():
        write_lock(project, entries)
    return paths


def find_project(start: Path | None = None):
    current = (start or Path.cwd()).resolve()
    for directory in [current, *current.parents]:
        if (directory / MANIFEST).exists():
            return Project(directory)
    return None


def require_project():
    project = find_project()
    if project is None:
        raise CliError(f'could not find {MANIFEST} in this directory or any parent; '
                       f'create a project with `esh new <name>`')
    return project


# ----- C compiler -----------------------------------------------------------

def find_c_compiler(preferred=None):
    candidates = [preferred] if preferred else []
    if os.environ.get('CC'):
        candidates.append(os.environ['CC'])
    candidates += ['clang', 'gcc', 'cc'] if IS_WINDOWS else ['cc', 'clang', 'gcc']
    for candidate in candidates:
        if candidate and shutil.which(candidate):
            return candidate
    return None


def compile_c(code, output, *, release, freestanding, links=(), cflags=(), cc=None):
    c_compiler = find_c_compiler(cc)
    if c_compiler is None:
        raise CliError('no C compiler found; install Clang or GCC (see `esh doctor`)')
    output.parent.mkdir(parents=True, exist_ok=True)
    cfile = output.with_suffix('.c') if output.suffix else output.parent / (output.name + '.c')
    cfile.write_text(code, encoding='utf-8')
    optimize = ['-O2'] if release else ['-O0', '-g']
    if freestanding:
        command = [c_compiler, '-std=c11', *optimize, '-ffreestanding', '-nostdlib', '-c',
                   str(cfile), '-o', str(output), *cflags]
    else:
        libraries = [f'-l{library}' for library in links]
        if not IS_WINDOWS:
            libraries.append('-lm')
        command = [c_compiler, '-std=c11', *optimize, str(cfile), '-o', str(output), *cflags, *libraries]
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode:
        raise CliError(f'C compiler failed ({c_compiler}):\n{result.stderr.strip()}')


# ----- compiling ESH --------------------------------------------------------

def report_compile_error(problem, fallback_source):
    token = problem.token
    source = Path(token.source) if token.source else fallback_source
    location = f'{source}:{token.line}:{token.column}'
    print(f'{paint("error", "1;31")}: {problem}', file=sys.stderr)
    print(f'  {paint("-->", "1;34")} {location}', file=sys.stderr)
    try:
        lines = source.read_text(encoding='utf-8').splitlines()
    except (OSError, UnicodeError, TypeError):
        lines = []
    if 0 < token.line <= len(lines):
        gutter = len(str(token.line))
        print(f'{" " * gutter} {paint("|", "1;34")}', file=sys.stderr)
        print(f'{paint(str(token.line), "1;34")} {paint("|", "1;34")} {lines[token.line - 1]}', file=sys.stderr)
        caret = ' ' * (token.column - 1) + paint('^', '1;31')
        print(f'{" " * gutter} {paint("|", "1;34")} {caret}', file=sys.stderr)


def compile_esh(entry, *, freestanding=False, roots=(), library=False):
    """Return (C code, links) or raise CliError after printing diagnostics."""
    try:
        return compiler.build_program(entry, freestanding, roots, library)
    except compiler.CompileError as problem:
        report_compile_error(problem, entry)
        raise CliError('could not compile due to the previous error') from None
    except (OSError, UnicodeError) as problem:
        raise CliError(str(problem)) from None
    except RecursionError:
        raise CliError('source nesting exceeds stage-zero limit') from None


def build_project(project, release, freestanding=None):
    started = time.perf_counter()
    freestanding = project.freestanding if freestanding is None else freestanding
    profile = 'release' if release else 'debug'
    if project.kind == 'lib':
        for source in project.sources():  # a library has no main
            compile_esh(source, freestanding=freestanding, roots=project.paths, library=True)
        status('Checked', f'library {project.name} v{project.version}')
        return None
    if project.entry is None or not project.entry.exists():
        raise CliError(f'entry file not found: {project.entry}')
    build_header(f'{project.name}@{project.version}', project.root, release)
    code, links = compile_esh(project.entry, freestanding=freestanding, roots=project.paths)
    suffix = '.o' if freestanding else EXE
    output = project.target / profile / (project.name + suffix)
    compile_c(code, output, release=release, freestanding=freestanding,
              links=list(dict.fromkeys(links + project.links)), cflags=project.cflags)
    finished_build(started)
    return output


def single_file_build(path, release, freestanding, output=None):
    if not path.is_file():
        raise CliError(f'file not found: {path}')
    started = time.perf_counter()
    build_header(path.stem, path.resolve(), release)
    owner = find_project(path.resolve().parent)
    code, links = compile_esh(path, freestanding=freestanding, roots=owner.paths if owner else ())
    if output is None:
        output = Path.cwd() / 'target' / ('release' if release else 'debug') / (
            path.stem + ('.o' if freestanding else EXE))
    compile_c(code, output, release=release, freestanding=freestanding, links=links)
    finished_build(started)
    return output


# ----- commands -------------------------------------------------------------

TEMPLATES = {
    'bin': '''// {name}: an ʃ# program.

func main() {{
    print("Hello from {name}!")
}}
''',
    'gui': '''// {name}: a desktop app using std.ui (needs SDL2).
import std.ui.*
import std.ui.window.Window

func main() {{
    let mut window = Window.open("{name}", 480, 320)
    let mut ui = Ui.new(480, 320)
    let mut clicks = 0
    while window.poll() {{
        ui.begin(window.input())
        ui.panel("{name}", 12, 12, 456, 296)
        ui.value("Clicks:", clicks)
        if ui.button("Click me") {{ clicks = clicks + 1 }}
        window.present(&ui.canvas)
        window.wait(16)
    }}
}}
''',
    'kernel': '''// {name}: a freestanding kernel object (no libc, no main).
// Link target/<profile>/{name}.o with your boot code and linker script.

export func esh_panic(message: str) {{
    while true {{ unsafe {{ asm("hlt") }} }}
}}

export func kernel_main() {{
    unsafe {{
        let screen = from_address<u16>(0xB8000)
        screen.write_volatile(0, 0x0F48)
        screen.write_volatile(1, 0x0F69)
    }}
    while true {{ unsafe {{ asm("hlt") }} }}
}}
''',
    'lib': '''package {package}

// Public functions of the {name} library.
func greeting() -> str {{
    return "Hello from {name}!"
}}
''',
}


def cmd_new(args, init=False):
    root = Path.cwd() if init else Path(args.name).resolve()
    name = args.name if not init else (args.name or root.name)
    if not re.fullmatch(r'[A-Za-z_][A-Za-z0-9_-]*', name):
        raise CliError(f'invalid project name {name!r}: use letters, digits, _ and -')
    if (root / MANIFEST).exists():
        raise CliError(f'{root / MANIFEST} already exists')
    if not init and root.exists() and any(root.iterdir()):
        raise CliError(f'destination {root} already exists and is not empty')
    template = args.template
    kind = 'lib' if template == 'lib' else 'bin'
    package = name.replace('-', '_')
    (root / 'src').mkdir(parents=True, exist_ok=True)
    lines = ['[package]', f'name = "{name}"', 'version = "0.1.0"', f'kind = "{kind}"']
    if kind == 'lib':
        source = root / 'src' / package / f'{package}.esh'
    else:
        source = root / 'src' / 'main.esh'
        lines.append('entry = "src/main.esh"')
    lines += ['', '[build]', f'freestanding = {"true" if template == "kernel" else "false"}',
              'cflags = []', 'links = []', '', '[dependencies]',
              '# mylib = "../mylib"', '# shapes = "github:owner/shapes@v1.0"', '']
    source.parent.mkdir(parents=True, exist_ok=True)
    if not source.exists():
        source.write_text(TEMPLATES[template].format(name=name, package=package), encoding='utf-8')
    (root / MANIFEST).write_text('\n'.join(lines), encoding='utf-8')
    if kind == 'bin' and template != 'kernel':
        tests = root / 'tests'
        tests.mkdir(exist_ok=True)
        if not (tests / 'smoke.esh').exists():
            (tests / 'smoke.esh').write_text(
                'func main() {\n    print(1 + 1)\n}\n', encoding='utf-8')
            (tests / 'smoke.out').write_text('2\n', encoding='utf-8')
    gitignore = root / '.gitignore'
    if not gitignore.exists():
        gitignore.write_text('/target\n', encoding='utf-8')
    status('Created', f'{template} project `{name}` at {root}')
    return 0


def cmd_build(args):
    path = Path(args.file).resolve() if args.file else None
    if path is not None and not path.is_dir():
        if not path.is_file():
            raise CliError(f'build path not found: {path}')
        single_file_build(path, args.release, args.freestanding, Path(args.output) if args.output else None)
        return 0
    if args.output:
        raise CliError('--output is only supported for single-file builds; projects build into target/')
    if path is not None:
        if not (path / MANIFEST).is_file():
            raise CliError(f'no {MANIFEST} in {path}; create a project there with `esh init`')
        project = Project(path)
    else:
        project = require_project()
    build_project(project, args.release, True if args.freestanding else None)
    return 0


def cmd_run(args):
    if args.file and Path(args.file).suffix == '.esh':
        output = single_file_build(Path(args.file), args.release, False)
        extra = args.args
    else:
        folder = Path(args.file) if args.file else None
        if folder is not None and (folder / MANIFEST).is_file():
            project, args.file = Project(folder.resolve()), None
        else:
            project = require_project()
        if project.kind == 'lib':
            raise CliError('a library has nothing to run; add a bin project that depends on it')
        if project.freestanding:
            raise CliError('freestanding projects build object files and cannot be run directly')
        output = build_project(project, args.release)
        extra = ([args.file] if args.file else []) + args.args
    try:
        display_output = output.relative_to(Path.cwd())
    except ValueError:
        display_output = output
    command = [str(display_output), *extra]
    display_command = subprocess.list2cmdline(command) if IS_WINDOWS else shlex.join(command)
    print(paint(f'  launch  {display_command}', '2'), file=sys.stderr)
    print(paint('\n  -- output --', '1;36'), file=sys.stderr, flush=True)
    started = time.perf_counter()
    result = subprocess.run([str(output), *extra])
    elapsed = time.perf_counter() - started
    outcome = 'finished' if result.returncode == 0 else f'exited with code {result.returncode}'
    color = '2' if result.returncode == 0 else '1;31'
    print(paint(f'\n  -- program {outcome} / {elapsed:.2f} seconds --', color),
          file=sys.stderr, flush=True)
    return result.returncode


def cmd_check(args):
    files = [Path(path) for path in args.files]
    failures = 0
    if files:
        for path in files:
            try:
                owner = find_project(path.resolve().parent)
                compile_esh(path, freestanding=args.freestanding or bool(owner and owner.freestanding),
                            roots=owner.paths if owner else (), library=args.lib)
                status('Checked', str(path))
            except CliError as problem:
                if 'previous error' not in str(problem):
                    error(str(problem))
                failures += 1
    else:
        project = require_project()
        targets = project.sources() if project.kind == 'lib' else [project.entry]
        for path in targets:
            try:
                compile_esh(path, freestanding=project.freestanding or args.freestanding,
                            roots=project.paths, library=project.kind == 'lib')
            except CliError as problem:
                if 'previous error' not in str(problem):
                    error(str(problem))
                failures += 1
        if not failures:
            status('Checked', f'{project.name} v{project.version}: no errors')
    if failures:
        error(f'{failures} file(s) with errors')
        return 1
    return 0


def cmd_test(args):
    project = require_project()
    tests = sorted((project.root / 'tests').glob('*.esh'))
    if args.filter:
        tests = [test for test in tests if args.filter in test.stem]
    if not tests:
        warning('no tests found in tests/*.esh')
        return 0
    passed = failed = 0
    for test in tests:
        output = project.target / 'tests' / (test.stem + EXE)
        try:
            code, links = compile_esh(test, roots=project.paths)
            compile_c(code, output, release=False, freestanding=False,
                      links=list(dict.fromkeys(links + project.links)), cflags=project.cflags)
            result = subprocess.run([str(output)], capture_output=True, text=True, timeout=args.timeout)
            expected_file = test.with_suffix('.out')
            ok = result.returncode == 0
            reason = f'exit code {result.returncode}' + (f': {result.stderr.strip()}' if result.stderr.strip() else '')
            if ok and expected_file.exists():
                expected = expected_file.read_text(encoding='utf-8')
                ok = result.stdout == expected
                reason = f'output differs\n  expected: {expected!r}\n  actual:   {result.stdout!r}'
        except CliError as problem:
            ok, reason = False, str(problem)
        except subprocess.TimeoutExpired:
            ok, reason = False, f'timed out after {args.timeout}s'
        if ok:
            passed += 1
            print(f'test {test.stem} ... {paint("ok", "32", sys.stdout)}')
        else:
            failed += 1
            print(f'test {test.stem} ... {paint("FAILED", "31", sys.stdout)}\n  {reason}')
    verdict = paint('ok', '32', sys.stdout) if not failed else paint('FAILED', '31', sys.stdout)
    print(f'\ntest result: {verdict}. {passed} passed; {failed} failed')
    return 1 if failed else 0


def cmd_fetch(args):
    project = require_project()
    paths = resolve_dependencies(project, update=args.update)
    project._paths = paths
    git_count = sum(1 for d in project.dependencies.values() if d['kind'] == 'git')
    status('Fetched' if not args.update else 'Updated',
           f'{len(paths) - len(project.own_paths)} dependency package root(s) '
           f'({git_count} direct git dependencies); lock file: {LOCKFILE}')
    return 0


def cmd_add(args):
    project = require_project()
    if args.name in project.dependencies:
        raise CliError(f'{args.name!r} is already a dependency')
    parse_dependency(args.name, args.source)  # validate
    manifest = project.root / MANIFEST
    text = manifest.read_text(encoding='utf-8')
    line = f'{args.name} = {json.dumps(args.source)}'
    if re.search(r'^\[dependencies\]\s*$', text, re.MULTILINE):
        text = re.sub(r'^(\[dependencies\]\s*\n)', lambda m: m.group(1) + line + '\n', text, count=1, flags=re.MULTILINE)
    else:
        text = text.rstrip('\n') + f'\n\n[dependencies]\n{line}\n'
    original = manifest.read_text(encoding='utf-8')
    manifest.write_text(text, encoding='utf-8')
    try:
        resolve_dependencies(Project(project.root))
    except CliError:
        manifest.write_text(original, encoding='utf-8')  # leave esh.toml untouched on failure
        raise
    status('Added', f'{args.name} = {args.source}')
    return 0


def cmd_clean(args):
    project = require_project()
    if project.target.exists():
        shutil.rmtree(project.target)
        status('Removed', str(project.target))
    return 0


def cmd_emit_c(args):
    if args.file:
        code, _ = compile_esh(Path(args.file), freestanding=args.freestanding)
    else:
        project = require_project()
        code, _ = compile_esh(project.entry, freestanding=project.freestanding or args.freestanding,
                              roots=project.paths)
    if args.output:
        Path(args.output).write_text(code, encoding='utf-8')
    else:
        sys.stdout.write(code)
    return 0


def std_packages():
    std = compiler.LIBRARY_ROOT / 'std'
    packages = []
    for directory in sorted({path.parent for path in std.rglob('*.esh')}):
        name = '.'.join(directory.relative_to(compiler.LIBRARY_ROOT).parts)
        summary = ''
        # Prefer `<dir>.esh` (the package overview), then other files alphabetically.
        files = sorted(directory.glob('*.esh'), key=lambda f: (f.stem != directory.name, f.name))
        for file in files:
            for line in file.read_text(encoding='utf-8').splitlines()[1:]:
                text = line.strip()
                if text.startswith(('#', '//')):
                    summary = text.lstrip('#/ ').strip()
                    break
                if text:
                    break
            if summary:
                break
        packages.append((name, summary))
    return packages


def cmd_std(args):
    for name, summary in std_packages():
        print(f'{paint(f"{name:<18}", "1;36", sys.stdout)} {summary}')
    print(f'\nstd version {compiler.__version__} at {compiler.LIBRARY_ROOT / "std"}')
    return 0


def git(*arguments, check=True):
    result = subprocess.run(['git', '-C', str(TOOLCHAIN_ROOT), *arguments], capture_output=True, text=True)
    if check and result.returncode:
        raise CliError(f'git {" ".join(arguments)} failed: {result.stderr.strip()}')
    return result.stdout.strip()


def toolchain_description():
    if not (TOOLCHAIN_ROOT / '.git').exists() or not shutil.which('git'):
        return f'esh {compiler.__version__}'
    revision = git('rev-parse', '--short', 'HEAD', check=False)
    branch = git('rev-parse', '--abbrev-ref', 'HEAD', check=False)
    channel = 'nightly' if branch == 'nightly' else (branch if branch != 'HEAD' else 'stable')
    return f'esh {compiler.__version__} ({channel} {revision})'


def cmd_version(args):
    print(toolchain_description())
    if args.verbose:
        print(f'toolchain: {TOOLCHAIN_ROOT}')
        print(f'python:    {platform.python_version()}')
        print(f'platform:  {platform.system()} {platform.machine()}')
    return 0


def cmd_update(args):
    """Update the compiler and std (they ship together) from the git checkout."""
    if not (TOOLCHAIN_ROOT / '.git').exists():
        raise CliError(f'{TOOLCHAIN_ROOT} is not a git checkout; reinstall with the install script')
    if not shutil.which('git'):
        raise CliError('git is required for `esh update`')
    if git('status', '--porcelain', '--untracked-files=no'):
        raise CliError(f'the toolchain at {TOOLCHAIN_ROOT} has local changes; commit or stash them first')
    before = toolchain_description()
    status('Fetching', 'latest toolchain')
    git('fetch', '--tags', '--quiet', 'origin')
    channel = args.channel
    if channel is None:
        branch = git('rev-parse', '--abbrev-ref', 'HEAD', check=False)
        channel = 'stable' if branch == 'HEAD' else branch
    if channel == 'stable':
        tags = [tag for tag in git('tag', '--list', 'v*', '--sort=-v:refname').splitlines() if tag]
        if not tags:
            raise CliError('no stable releases (v* tags) published yet; try `esh update --channel nightly`')
        target = tags[0]
        if args.check:
            print(f'latest stable: {target}; installed: {before}')
            return 0
        git('checkout', '--quiet', target)
    else:
        if args.check:
            behind = git('rev-list', '--count', f'HEAD..origin/{channel}', check=False) or '?'
            print(f'{channel}: {behind} new commit(s); installed: {before}')
            return 0
        git('checkout', '--quiet', channel)
        git('merge', '--ff-only', '--quiet', f'origin/{channel}')
    after = toolchain_description()
    status('Updated', f'{before} -> {after}' if before != after else f'{after} (already up to date)')
    return 0


def cmd_doctor(args):
    problems = 0

    def report(ok, label, detail):
        nonlocal problems
        mark = paint('ok', '32', sys.stdout) if ok else paint('missing', '31', sys.stdout)
        print(f'[{mark}] {label}: {detail}')
        if not ok:
            problems += 1

    report(sys.version_info >= (3, 10), 'python', platform.python_version() + ' (3.10+ required)')
    c_compiler = find_c_compiler()
    if c_compiler:
        version = subprocess.run([c_compiler, '--version'], capture_output=True, text=True).stdout.splitlines()
        report(True, 'C compiler', f'{c_compiler} ({version[0] if version else "unknown version"})')
    else:
        hint = 'install LLVM/Clang or MinGW-w64' if IS_WINDOWS else 'install clang or gcc'
        report(False, 'C compiler', hint)
    report(bool(shutil.which('git')), 'git', 'needed for `esh update`')
    has_sdl = False
    if shutil.which('pkg-config'):
        has_sdl = subprocess.run(['pkg-config', '--exists', 'sdl2'], capture_output=True).returncode == 0
    print(f'[{paint("ok", "32", sys.stdout) if has_sdl else paint("optional", "33", sys.stdout)}] '
          f'SDL2: {"found" if has_sdl else "not found (only needed for std.ui.window)"}')
    print(f'toolchain: {toolchain_description()} at {TOOLCHAIN_ROOT}')
    print(f'platform:  {platform.system()} {platform.machine()}')
    return 1 if problems else 0


# ----- entry point ----------------------------------------------------------

def make_parser():
    parser = argparse.ArgumentParser(
        prog='esh', description='ʃ# toolchain: create, check, build, run, test, and update.')
    parser.add_argument('-V', '--version', action='store_true', help='print the toolchain version')
    commands = parser.add_subparsers(dest='command', metavar='<command>')

    new = commands.add_parser('new', help='create a new project in a new directory')
    new.add_argument('name')
    group = new.add_mutually_exclusive_group()
    for template in ('bin', 'lib', 'gui', 'kernel'):
        group.add_argument(f'--{template}', dest='template', action='store_const', const=template,
                           help=f'{template} template' + (' (default)' if template == 'bin' else ''))
    new.set_defaults(template='bin')

    init = commands.add_parser('init', help='create a project in the current directory')
    init.add_argument('name', nargs='?')
    group = init.add_mutually_exclusive_group()
    for template in ('bin', 'lib', 'gui', 'kernel'):
        group.add_argument(f'--{template}', dest='template', action='store_const', const=template)
    init.set_defaults(template='bin')

    for name, helptext in (('build', 'compile a project folder (or one .esh file)'),
                           ('run', 'build and run the project (or one .esh file)')):
        command = commands.add_parser(name, help=helptext)
        command.add_argument('file', nargs='?',
                             help='project folder or .esh file (default: current project)'
                             if name == 'build' else 'project folder or .esh file (default: current project)')
        command.add_argument('-r', '--release', action='store_true', help='optimized build')
        if name == 'build':
            command.add_argument('--freestanding', action='store_true', help='no libc; emit an object file')
            command.add_argument('-o', '--output', help='output path (single-file builds)')
        else:
            command.add_argument('args', nargs=argparse.REMAINDER, help='arguments for the program (after --)')

    check = commands.add_parser('check', help='type-check without building')
    check.add_argument('files', nargs='*', help='.esh files (default: the current project)')
    check.add_argument('--freestanding', action='store_true')
    check.add_argument('--lib', action='store_true', help='files are library code without main()')

    test = commands.add_parser('test', help='build and run tests/*.esh (compare with .out files)')
    test.add_argument('filter', nargs='?', help='only run tests whose name contains this')
    test.add_argument('--timeout', type=int, default=30)

    fetch = commands.add_parser('fetch', help='download git/GitHub dependencies (respects esh.lock)')
    fetch.add_argument('--update', action='store_true', help='move dependencies to their newest matching commits')

    add = commands.add_parser('add', help='add a dependency to esh.toml')
    add.add_argument('name')
    add.add_argument('source', help='"../path", "github:owner/repo", or "github:owner/repo@v1.0"')

    commands.add_parser('clean', help='remove the target directory')

    emit = commands.add_parser('emit-c', help='print the generated C')
    emit.add_argument('file', nargs='?')
    emit.add_argument('-o', '--output')
    emit.add_argument('--freestanding', action='store_true')

    commands.add_parser('std', help='list standard library packages')

    update = commands.add_parser('update', help='update the compiler and std library')
    update.add_argument('--channel', choices=['stable', 'nightly'], help='switch release channel')
    update.add_argument('--check', action='store_true', help='only report whether an update exists')

    version = commands.add_parser('version', help='print version information')
    version.add_argument('-v', '--verbose', action='store_true')

    commands.add_parser('doctor', help='check that required tools are installed')
    return parser


HANDLERS = {
    'new': lambda args: cmd_new(args),
    'init': lambda args: cmd_new(args, init=True),
    'build': cmd_build, 'run': cmd_run, 'check': cmd_check, 'test': cmd_test,
    'fetch': cmd_fetch, 'add': cmd_add, 'clean': cmd_clean, 'emit-c': cmd_emit_c, 'std': cmd_std, 'update': cmd_update,
    'version': cmd_version, 'doctor': cmd_doctor,
}


def main(argv=None):
    parser = make_parser()
    args = parser.parse_args(argv)
    if args.version:
        print(toolchain_description())
        return 0
    if not args.command:
        print_welcome(parser)
        return 0
    if getattr(args, 'args', None) and args.args[0] == '--':
        args.args = args.args[1:]
    try:
        return HANDLERS[args.command](args)
    except CliError as problem:
        error(str(problem))
        return 1
    except KeyboardInterrupt:
        return 130


if __name__ == '__main__':
    sys.exit(main())
