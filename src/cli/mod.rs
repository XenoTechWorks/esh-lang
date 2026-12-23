//! `esh`: the ESH toolchain manager and build tool (like cargo).
//!
//! Runs on Linux, macOS, and Windows with a C compiler (GCC or Clang; on
//! Windows use Clang or MinGW-w64 GCC).

pub mod output;
pub mod project;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use output::{build_header, error, finished_build, paint, paint_on, status, warning, Stream};
use project::{find_project, read_text, require_project, resolve, valid_name, write_text, Kind, Project, LOCKFILE, MANIFEST};

use crate::error::EshError;

#[derive(Debug)]
pub struct CliError(pub String);

pub type CliResult<T> = Result<T, CliError>;

const PREVIOUS_ERROR: &str = "could not compile due to the previous error";
const EXE: &str = std::env::consts::EXE_SUFFIX;
const IS_WINDOWS: bool = cfg!(windows);

fn io_error(context: &str, path: &Path, error: std::io::Error) -> CliError {
    CliError(format!("{} {}: {}", context, path.display(), error))
}

/// Find an executable like `shutil.which`.
pub fn which(name: &str) -> Option<PathBuf> {
    let executable = |path: &Path| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            path.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
        }
        #[cfg(not(unix))]
        {
            path.is_file()
        }
    };
    let extensions: Vec<String> = if IS_WINDOWS {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into());
        std::iter::once(String::new()).chain(pathext.split(';').map(str::to_string)).collect()
    } else {
        vec![String::new()]
    };
    let candidates = |base: PathBuf| extensions.iter().map(move |ext| PathBuf::from(format!("{}{}", base.display(), ext)));
    if name.contains('/') || name.contains('\\') {
        return candidates(PathBuf::from(name)).find(|p| executable(p));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).flat_map(|dir| candidates(dir.join(name))).find(|p| executable(p))
}

// ----- arguments --------------------------------------------------------------

/// Parsed arguments of one command: flags seen, option values, positionals.
#[derive(Default)]
struct Args {
    flags: Vec<&'static str>,
    values: Vec<(&'static str, String)>,
    positional: Vec<String>,
    /// For `run`: arguments for the program.
    rest: Vec<String>,
}

impl Args {
    fn flag(&self, name: &str) -> bool {
        self.flags.contains(&name)
    }
    fn value(&self, name: &str) -> Option<&str> {
        self.values.iter().rev().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }
    fn all(&self, name: &str) -> Vec<String> {
        self.values.iter().filter(|(n, _)| *n == name).map(|(_, v)| v.clone()).collect()
    }
    fn first(&self) -> Option<&str> {
        self.positional.first().map(String::as_str)
    }
}

/// An option: canonical name, spellings, and whether it takes a value.
struct Opt(&'static str, &'static [&'static str], bool);

const RELEASE: Opt = Opt("release", &["-r", "--release"], false);
const FREESTANDING: Opt = Opt("freestanding", &["--freestanding"], false);
const OUTPUT: Opt = Opt("output", &["-o", "--output"], true);
const CC: Opt = Opt("cc", &["--cc"], true);
const PATH: Opt = Opt("path", &["-I", "--path"], true);
const CFLAG: Opt = Opt("cflag", &["--cflag"], true);

fn parse_args(command: &str, raw: &[String], options: &[Opt], max_positional: usize, passthrough: bool) -> CliResult<Args> {
    let mut args = Args::default();
    let mut index = 0;
    while index < raw.len() {
        let arg = &raw[index];
        index += 1;
        if arg == "--" {
            if passthrough {
                args.rest.extend(raw[index..].iter().cloned());
                break;
            }
            args.positional.extend(raw[index..].iter().cloned());
            break;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            let (spelling, inline) = match arg.split_once('=') {
                Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
                _ => (arg.as_str(), None),
            };
            if let Some(option) = options.iter().find(|o| o.1.contains(&spelling)) {
                if option.2 {
                    let value = match inline {
                        Some(value) => value,
                        None if index < raw.len() => {
                            index += 1;
                            raw[index - 1].clone()
                        }
                        None => return Err(CliError(format!("esh {}: {} expects a value", command, spelling))),
                    };
                    args.values.push((option.0, value));
                } else {
                    args.flags.push(option.0);
                }
                continue;
            }
            if passthrough && !args.positional.is_empty() {
                args.rest.push(arg.clone());
                continue;
            }
            return Err(CliError(format!("esh {}: unrecognized option {}; see `esh {} --help`", command, arg, command)));
        }
        if args.positional.len() < max_positional {
            args.positional.push(arg.clone());
        } else if passthrough {
            args.rest.push(arg.clone());
        } else {
            return Err(CliError(format!("esh {}: unexpected argument {:?}; see `esh {} --help`", command, arg, command)));
        }
    }
    Ok(args)
}

// ----- compiling ----------------------------------------------------------------

/// Compile ESH to C; returns (C code, libraries) or prints diagnostics.
fn compile_esh(entry: &Path, freestanding: bool, roots: &[PathBuf], library: bool) -> CliResult<(String, Vec<String>)> {
    compile_esh_files(entry, freestanding, roots, library).map(|(code, links, _)| (code, links))
}

/// Compile to C; also returns every source file read.
fn compile_esh_files(entry: &Path, freestanding: bool, roots: &[PathBuf], library: bool) -> CliResult<(String, Vec<String>, Vec<PathBuf>)> {
    let (entry, roots, color) = (entry.to_path_buf(), roots.to_vec(), output::use_color(Stream::Err));
    // Tokens hold Rc, so diagnostics are rendered on the compiler thread.
    let result = crate::with_big_stack(move || {
        crate::build_program_files(&entry, freestanding, &roots, library).map_err(|problem| match problem {
            EshError::Compile(problem) => {
                let path = problem.token.source.as_deref().map(PathBuf::from).unwrap_or_else(|| entry.clone());
                Ok(output::render_diagnostic(&problem.message, &path, problem.token.line, problem.token.column, color))
            }
            EshError::Other(message) => Err(message),
        })
    });
    match result {
        Ok(compiled) => Ok(compiled),
        Err(Ok(diagnostic)) => {
            eprint!("{}", diagnostic);
            Err(CliError(PREVIOUS_ERROR.into()))
        }
        Err(Err(message)) => Err(CliError(message)),
    }
}

fn find_c_compiler(preferred: Option<&str>) -> CliResult<String> {
    if let Some(preferred) = preferred {
        return which(preferred).map(|_| preferred.to_string()).ok_or_else(|| CliError(format!("C compiler not found: {}", preferred)));
    }
    let mut candidates: Vec<String> = std::env::var("CC").ok().filter(|c| !c.is_empty()).into_iter().collect();
    let defaults: &[&str] = if IS_WINDOWS { &["clang", "gcc", "cc"] } else { &["cc", "clang", "gcc"] };
    candidates.extend(defaults.iter().map(|c| c.to_string()));
    candidates
        .into_iter()
        .find(|c| which(c).is_some())
        .ok_or_else(|| CliError("no C compiler found; install Clang or GCC (see `esh doctor`)".into()))
}

struct CBuild<'a> {
    release: bool,
    freestanding: bool,
    links: &'a [String],
    cflags: &'a [String],
    cc: Option<&'a str>,
}

fn compile_c(code: &str, output: &Path, options: &CBuild) -> CliResult<()> {
    let c_compiler = find_c_compiler(options.cc)?;
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| io_error("cannot create", parent, e))?;
    }
    let cfile = if output.extension().is_some() {
        output.with_extension("c")
    } else {
        PathBuf::from(format!("{}.c", output.display()))
    };
    let mut command = Command::new(&c_compiler);
    command.arg("-std=c11");
    command.args(if options.release { &["-O2"][..] } else { &["-O0", "-g"][..] });
    if options.freestanding {
        command.args(["-ffreestanding", "-nostdlib", "-c"]).arg(&cfile).arg("-o").arg(output).args(options.cflags);
    } else {
        command.arg(&cfile).arg("-o").arg(output).args(options.cflags);
        command.args(options.links.iter().map(|l| format!("-l{}", l)));
        if !IS_WINDOWS {
            command.arg("-lm");
        }
    }
    // Skip the C compiler when the code, compiler, and flags are unchanged.
    let stamp_file = PathBuf::from(format!("{}.stamp", cfile.display()));
    let stamp = crate::sha1::hex(format!("{}\n{:?}\n{}", c_compiler, command.get_args().collect::<Vec<_>>(), code).as_bytes());
    if output.exists() && std::fs::read_to_string(&cfile).is_ok_and(|old| old == code) && std::fs::read_to_string(&stamp_file).is_ok_and(|old| old == stamp) {
        return Ok(());
    }
    let _ = std::fs::remove_file(&stamp_file);
    write_text(&cfile, code)?;
    let result = command.stdin(Stdio::null()).output().map_err(|e| CliError(format!("cannot run C compiler {}: {}", c_compiler, e)))?;
    if !result.status.success() {
        return Err(CliError(format!(
            "C compiler failed ({}):\n{}",
            c_compiler,
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    let _ = std::fs::write(&stamp_file, stamp);
    Ok(())
}

fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// Options shared by commands that compile: `--cc`, `-I`, `--cflag`.
struct Extra {
    cc: Option<String>,
    paths: Vec<PathBuf>,
    cflags: Vec<String>,
}

impl Extra {
    fn from(args: &Args) -> Extra {
        Extra { cc: args.value("cc").map(str::to_string), paths: args.all("path").into_iter().map(PathBuf::from).collect(), cflags: args.all("cflag") }
    }
    fn roots(&self, base: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut roots = base;
        roots.extend(self.paths.iter().cloned());
        roots
    }
}

fn build_project(project: &Project, release: bool, freestanding: Option<bool>, extra: &Extra) -> CliResult<Option<PathBuf>> {
    let started = Instant::now();
    let freestanding = freestanding.unwrap_or(project.freestanding);
    let roots = extra.roots(project.paths()?);
    if project.kind == Kind::Lib {
        for source in project.sources() {
            compile_esh(&source, freestanding, &roots, true)?;
        }
        status("Checked", &format!("library {} v{}", project.name, project.version));
        return Ok(None);
    }
    let entry = match &project.entry {
        Some(entry) if entry.exists() => entry.clone(),
        other => {
            return Err(CliError(format!(
                "entry file not found: {}",
                other.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "None".into())
            )))
        }
    };
    build_header(&format!("{}@{}", project.name, project.version), &project.root, release);
    let (code, links) = compile_esh(&entry, freestanding, &roots, false)?;
    let suffix = if freestanding { ".o" } else { EXE };
    let output = project.target().join(if release { "release" } else { "debug" }).join(format!("{}{}", project.name, suffix));
    let links = unique(links.into_iter().chain(project.links.iter().cloned()));
    let cflags: Vec<String> = project.cflags.iter().chain(&extra.cflags).cloned().collect();
    compile_c(&code, &output, &CBuild { release, freestanding, links: &links, cflags: &cflags, cc: extra.cc.as_deref() })?;
    finished_build(started);
    Ok(Some(output))
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn refuse_overwrite(source: &Path, output: Option<&Path>) -> CliResult<()> {
    match output {
        Some(output) if same_file(source, output) => Err(CliError(format!("refusing to overwrite the source file {}", source.display()))),
        _ => Ok(()),
    }
}

fn current_dir() -> CliResult<PathBuf> {
    std::env::current_dir().map_err(|e| CliError(format!("cannot read the current directory: {}", e)))
}

fn single_file_build(path: &Path, release: bool, freestanding: bool, output: Option<PathBuf>, extra: &Extra) -> CliResult<PathBuf> {
    if !path.is_file() {
        return Err(CliError(format!("file not found: {}", path.display())));
    }
    refuse_overwrite(path, output.as_deref())?;
    let started = Instant::now();
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    build_header(&stem, &resolve(path), release);
    let owner = find_project(resolve(path).parent().unwrap_or(Path::new(".")))?;
    let roots = extra.roots(match &owner {
        Some(owner) => owner.paths()?,
        None => Vec::new(),
    });
    let (code, links) = compile_esh(path, freestanding, &roots, false)?;
    let output = match output {
        Some(output) => output,
        None => current_dir()?
            .join("target")
            .join(if release { "release" } else { "debug" })
            .join(format!("{}{}", stem, if freestanding { ".o" } else { EXE })),
    };
    compile_c(&code, &output, &CBuild { release, freestanding, links: &links, cflags: &extra.cflags, cc: extra.cc.as_deref() })?;
    finished_build(started);
    Ok(output)
}

// ----- commands ------------------------------------------------------------------

const TEMPLATE_BIN: &str = r#"// NAME: an ESH program.

func main() {
    print("Hello from NAME!")
}
"#;

const TEMPLATE_GUI: &str = r#"// NAME: a desktop app using std.ui (needs SDL2).
import std.ui.*
import std.ui.window.Window

func main() {
    let mut window = Window.open("NAME", 480, 320)
    let mut ui = Ui.new(480, 320)
    let mut clicks = 0
    while window.poll() {
        ui.begin(window.input())
        ui.panel("NAME", 12, 12, 456, 296)
        ui.value("Clicks:", clicks)
        if ui.button("Click me") { clicks = clicks + 1 }
        window.present(&ui.canvas)
        window.wait(16)
    }
}
"#;

const TEMPLATE_KERNEL: &str = r#"// NAME: a freestanding kernel object (no libc, no main).
// Link target/<profile>/NAME.o with your boot code and linker script.

export func esh_panic(message: str) {
    while true { unsafe { asm("hlt") } }
}

export func kernel_main() {
    unsafe {
        let screen = from_address<u16>(0xB8000)
        screen.write_volatile(0, 0x0F48)
        screen.write_volatile(1, 0x0F69)
    }
    while true { unsafe { asm("hlt") } }
}
"#;

const TEMPLATE_LIB: &str = r#"package PACKAGE

// Public functions of the NAME library.
func greeting() -> str {
    return "Hello from NAME!"
}
"#;

const TEMPLATES: &[Opt] = &[
    Opt("bin", &["--bin"], false),
    Opt("lib", &["--lib"], false),
    Opt("gui", &["--gui"], false),
    Opt("kernel", &["--kernel"], false),
];

fn cmd_new(raw: &[String], init: bool) -> CliResult<i32> {
    let command = if init { "init" } else { "new" };
    let args = parse_args(command, raw, TEMPLATES, 1, false)?;
    if args.flags.len() > 1 {
        return Err(CliError(format!("esh {}: choose only one of --bin, --lib, --gui, --kernel", command)));
    }
    let template = args.flags.first().copied().unwrap_or("bin");
    let cwd = current_dir()?;
    let (root, name) = if init {
        let name = args.first().map(str::to_string).unwrap_or_else(|| cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        (cwd.clone(), name)
    } else {
        let name = args.first().ok_or_else(|| CliError("esh new: missing project name; usage: esh new <name>".into()))?.to_string();
        (cwd.join(&name), name)
    };
    if !valid_name(&name) {
        return Err(CliError(format!("invalid project name {:?}: use letters, digits, _ and -", name)));
    }
    if root.join(MANIFEST).exists() {
        return Err(CliError(format!("{} already exists", root.join(MANIFEST).display())));
    }
    if !init && root.read_dir().map(|mut d| d.next().is_some()).unwrap_or(false) {
        return Err(CliError(format!("destination {} already exists and is not empty", root.display())));
    }
    let kind = if template == "lib" { "lib" } else { "bin" };
    let package = name.replace('-', "_");
    let mkdir = |dir: &Path| std::fs::create_dir_all(dir).map_err(|e| io_error("cannot create", dir, e));
    mkdir(&root.join("src"))?;
    let mut lines = vec!["[package]".to_string(), format!("name = \"{}\"", name), "version = \"0.1.0\"".into(), format!("kind = \"{}\"", kind)];
    let source = if kind == "lib" {
        root.join("src").join(&package).join(format!("{}.esh", package))
    } else {
        lines.push("entry = \"src/main.esh\"".into());
        root.join("src").join("main.esh")
    };
    lines.extend(
        [
            "",
            "[build]",
            if template == "kernel" { "freestanding = true" } else { "freestanding = false" },
            "cflags = []",
            "links = []",
            "",
            "[dependencies]",
            "# mylib = \"../mylib\"",
            "# shapes = \"github:owner/shapes@v1.0\"",
            "",
        ]
        .map(str::to_string),
    );
    mkdir(source.parent().unwrap())?;
    if !source.exists() {
        let body = match template {
            "lib" => TEMPLATE_LIB,
            "gui" => TEMPLATE_GUI,
            "kernel" => TEMPLATE_KERNEL,
            _ => TEMPLATE_BIN,
        };
        write_text(&source, &body.replace("PACKAGE", &package).replace("NAME", &name))?;
    }
    write_text(&root.join(MANIFEST), &lines.join("\n"))?;
    if kind == "bin" && template != "kernel" {
        let tests = root.join("tests");
        mkdir(&tests)?;
        if !tests.join("smoke.esh").exists() {
            write_text(&tests.join("smoke.esh"), "func main() {\n    print(1 + 1)\n}\n")?;
            write_text(&tests.join("smoke.out"), "2\n")?;
        }
    }
    if !root.join(".gitignore").exists() {
        write_text(&root.join(".gitignore"), "/target\n")?;
    }
    status("Created", &format!("{} project `{}` at {}", template, name, root.display()));
    Ok(0)
}

fn cmd_build(raw: &[String]) -> CliResult<i32> {
    let args = parse_args("build", raw, &[RELEASE, FREESTANDING, OUTPUT, CC, PATH, CFLAG], 1, false)?;
    let extra = Extra::from(&args);
    let release = args.flag("release");
    let output = args.value("output").map(PathBuf::from);
    let path = args.first().map(|p| resolve(Path::new(p)));
    if let Some(path) = path.as_ref().filter(|p| !p.is_dir()) {
        if !path.is_file() {
            return Err(CliError(format!("build path not found: {}", path.display())));
        }
        single_file_build(path, release, args.flag("freestanding"), output, &extra)?;
        return Ok(0);
    }
    if output.is_some() {
        return Err(CliError("--output is only supported for single-file builds; projects build into target/".into()));
    }
    let project = match path {
        Some(path) => {
            if !path.join(MANIFEST).is_file() {
                return Err(CliError(format!("no {} in {}; create a project there with `esh init`", MANIFEST, path.display())));
            }
            Project::load(&path)?
        }
        None => require_project()?,
    };
    build_project(&project, release, args.flag("freestanding").then_some(true), &extra)?;
    Ok(0)
}

fn cmd_run(raw: &[String]) -> CliResult<i32> {
    let args = parse_args("run", raw, &[RELEASE, FREESTANDING, OUTPUT, CC, PATH, CFLAG], 1, true)?;
    let extra = Extra::from(&args);
    let release = args.flag("release");
    let mut program_args = args.rest.clone();
    let output = match args.first() {
        Some(file) if Path::new(file).extension().is_some_and(|e| e == "esh") => {
            if args.flag("freestanding") {
                return Err(CliError("freestanding programs build object files and cannot be run directly; use `esh build --freestanding`".into()));
            }
            single_file_build(Path::new(file), release, false, args.value("output").map(PathBuf::from), &extra)?
        }
        first => {
            if args.value("output").is_some() {
                return Err(CliError("--output is only supported for single-file builds; projects build into target/".into()));
            }
            let project = match first {
                Some(folder) if Path::new(folder).join(MANIFEST).is_file() => Project::load(&resolve(Path::new(folder)))?,
                _ => {
                    if let Some(first) = first {
                        program_args.insert(0, first.to_string());
                    }
                    require_project()?
                }
            };
            if project.kind == Kind::Lib {
                return Err(CliError("a library has nothing to run; add a bin project that depends on it".into()));
            }
            if project.freestanding || args.flag("freestanding") {
                return Err(CliError("freestanding projects build object files and cannot be run directly".into()));
            }
            build_project(&project, release, None, &extra)?.expect("bin projects produce an executable")
        }
    };
    let display = output.strip_prefix(current_dir()?).map(Path::to_path_buf).unwrap_or_else(|_| output.clone());
    let mut shown = vec![display.to_string_lossy().into_owned()];
    shown.extend(program_args.iter().cloned());
    eprintln!("{}", paint(&format!("  launch  {}", output::shell_join(&shown)), "2"));
    eprintln!("{}", paint("\n  -- output --", "1;36"));
    let _ = std::io::stderr().flush();
    let started = Instant::now();
    let program = if output.is_absolute() { output.clone() } else { current_dir()?.join(&output) };
    let status = Command::new(&program).args(&program_args).status().map_err(|e| io_error("cannot run", &program, e))?;
    let code = exit_code(&status);
    let outcome = if code == 0 { "finished".to_string() } else { format!("exited with code {}", code) };
    eprintln!(
        "{}",
        paint(&format!("\n  -- program {} / {:.2} seconds --", outcome, started.elapsed().as_secs_f64()), if code == 0 { "2" } else { "1;31" })
    );
    Ok(code)
}

fn exit_code(status: &std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

fn report_failure(problem: &CliError) {
    if problem.0 != PREVIOUS_ERROR {
        error(&problem.0);
    }
}

fn cmd_check(raw: &[String]) -> CliResult<i32> {
    let args = parse_args("check", raw, &[FREESTANDING, Opt("lib", &["--lib"], false), PATH], usize::MAX, false)?;
    let extra = Extra::from(&args);
    let mut failures = 0;
    if !args.positional.is_empty() {
        for file in &args.positional {
            let path = Path::new(file);
            let checked = (|| {
                let owner = find_project(resolve(path).parent().unwrap_or(Path::new(".")))?;
                let freestanding = args.flag("freestanding") || owner.as_ref().is_some_and(|o| o.freestanding);
                let roots = extra.roots(match &owner {
                    Some(owner) => owner.paths()?,
                    None => Vec::new(),
                });
                compile_esh(path, freestanding, &roots, args.flag("lib"))
            })();
            match checked {
                Ok(_) => status("Checked", file),
                Err(problem) => {
                    report_failure(&problem);
                    failures += 1;
                }
            }
        }
    } else {
        let project = require_project()?;
        let roots = extra.roots(project.paths()?);
        let targets: Vec<PathBuf> = match project.kind {
            Kind::Lib => project.sources(),
            Kind::Bin => project.entry.iter().cloned().collect(),
        };
        let freestanding = project.freestanding || args.flag("freestanding");
        let header = format!(
            "{} {} {:?} {} {:?} {:?}",
            crate::VERSION,
            compiler_fingerprint(),
            roots,
            freestanding,
            project.kind == Kind::Lib,
            targets
        );
        let cache_file = project.target().join("check.cache");
        if check_cache_fresh(&cache_file, &header) {
            status("Checked", &format!("{} v{}: no errors (nothing changed)", project.name, project.version));
            return Ok(0);
        }
        let mut read: Vec<PathBuf> = Vec::new();
        for path in targets {
            match compile_esh_files(&path, freestanding, &roots, project.kind == Kind::Lib) {
                Ok((_, _, files)) => read.extend(files),
                Err(problem) => {
                    report_failure(&problem);
                    failures += 1;
                }
            }
        }
        if failures == 0 {
            save_check_cache(&cache_file, &header, &read);
            status("Checked", &format!("{} v{}: no errors", project.name, project.version));
        } else {
            let _ = std::fs::remove_file(&cache_file);
        }
    }
    if failures > 0 {
        error(&format!("{} file(s) with errors", failures));
        return Ok(1);
    }
    Ok(0)
}

/// Run a program, capturing output, killing it after `timeout`.
fn run_captured(program: &Path, args: &[String], timeout: Duration) -> CliResult<Option<(i32, String, String)>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| io_error("cannot run", program, e))?;
    let drain = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| CliError(e.to_string()))? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let (out, err) = (stdout.join().unwrap_or_default(), stderr.join().unwrap_or_default());
    Ok(status.map(|status| (exit_code(&status), out, err)))
}

fn debug_str(text: &str) -> String {
    format!("{:?}", text)
}

/// Build a test runner from the `test` blocks of `files`; None if they have none.
fn compile_tests(files: &[PathBuf], own: &[PathBuf], roots: &[PathBuf]) -> CliResult<Option<(String, Vec<String>)>> {
    let (files, own, roots, color) = (files.to_vec(), own.to_vec(), roots.to_vec(), output::use_color(Stream::Err));
    let first = files[0].clone();
    let result = crate::with_big_stack(move || {
        crate::build_tests(&files, &own, &roots).map_err(|problem| match problem {
            EshError::Compile(problem) => {
                let path = problem.token.source.as_deref().map(PathBuf::from).unwrap_or_else(|| first.clone());
                Ok(output::render_diagnostic(&problem.message, &path, problem.token.line, problem.token.column, color))
            }
            EshError::Other(message) => Err(message),
        })
    });
    match result {
        Ok(compiled) => Ok(compiled),
        Err(Ok(diagnostic)) => {
            eprint!("{}", diagnostic);
            Err(CliError(PREVIOUS_ERROR.into()))
        }
        Err(Err(message)) => Err(CliError(message)),
    }
}

/// Settings shared by every test program of one `esh test` run.
struct TestRun<'a> {
    target: PathBuf,
    roots: Vec<PathBuf>,
    links: &'a [String],
    cflags: &'a [String],
    cc: Option<&'a str>,
    timeout: u64,
    filter: Option<String>,
    cache: bool,
}

impl TestRun<'_> {
    /// Build and run one test runner; returns (passed, failed). When the C
    /// code, compiler, and flags match the last passing run, the run is
    /// skipped and its report repeated: such a run cannot have changed
    /// (unless the tests read files or the environment; use --no-cache).
    fn run_blocks(&self, label: &str, code: &str, links: Vec<String>, whole_file: bool) -> CliResult<(usize, usize)> {
        let filter = if whole_file { None } else { self.filter.clone() };
        let links = unique(links.into_iter().chain(self.links.iter().cloned()));
        let seed = std::env::var("ESH_TEST_SEED").unwrap_or_default();
        let key_text = format!(
            "{}\n{}\n{:?}\n{:?}\n{:?}\n{}\n{}",
            crate::VERSION,
            self.cc.unwrap_or(""),
            self.cflags,
            links,
            filter,
            seed,
            code
        );
        let key = crate::sha1::hex(key_text.as_bytes());
        let cache_dir = self.target.join("tests").join("cache");
        let cache_file = cache_dir.join(format!("{}.pass", label));
        if self.cache {
            if let Ok(saved) = std::fs::read_to_string(&cache_file) {
                if let Some(report) = saved.strip_prefix(&format!("{}\n", key)) {
                    let (passed, failed) = print_test_report(report, true);
                    return Ok((passed, failed));
                }
            }
        }
        let output = self.target.join("tests").join(format!("{}{}", label, EXE));
        compile_c(code, &output, &CBuild { release: false, freestanding: false, links: &links, cflags: self.cflags, cc: self.cc })?;
        let args: Vec<String> = filter.iter().cloned().collect();
        let Some((status, stdout, stderr)) = run_captured(&output, &args, Duration::from_secs(self.timeout))? else {
            println!("test {} ... {}\n  timed out after {}s", label, paint_on(Stream::Out, "FAILED", "31"), self.timeout);
            return Ok((0, 1));
        };
        let (passed, mut failed) = print_test_report(&stdout, false);
        if !stderr.trim().is_empty() {
            print!("{}", stderr);
        }
        if status != 0 && failed == 0 {
            println!("test {} ... {}\n  exit code {}", label, paint_on(Stream::Out, "FAILED", "31"), status);
            failed = 1;
        }
        if failed == 0 && self.cache {
            let _ = std::fs::create_dir_all(&cache_dir);
            let _ = std::fs::write(&cache_file, format!("{}\n{}", key, stdout));
        } else {
            let _ = std::fs::remove_file(&cache_file);
        }
        Ok((passed, failed))
    }
}

/// Echo a runner's report (without its summary line), colored; count results.
fn print_test_report(report: &str, cached: bool) -> (usize, usize) {
    let (mut passed, mut failed) = (0, 0);
    for line in report.lines() {
        if line.starts_with("test result:") || (line.is_empty() && !failed > 0) {
            continue;
        }
        if let Some(name) = line.strip_prefix("test ").and_then(|rest| rest.strip_suffix(" ... ok")) {
            passed += 1;
            let note = if cached { " (cached)" } else { "" };
            println!("test {} ... {}{}", name, paint_on(Stream::Out, "ok", "32"), note);
        } else if line.starts_with("test ") && line.contains(" ... FAILED") {
            failed += 1;
            println!("{}", line.replace("FAILED", &paint_on(Stream::Out, "FAILED", "31")));
        } else {
            println!("{}", line);
        }
    }
    (passed, failed)
}

fn cmd_test(raw: &[String]) -> CliResult<i32> {
    let args = parse_args(
        "test",
        raw,
        &[Opt("timeout", &["--timeout"], true), Opt("no-cache", &["--no-cache"], false), CC, PATH, CFLAG],
        1,
        false,
    )?;
    let extra = Extra::from(&args);
    let timeout: u64 = match args.value("timeout") {
        Some(text) => text.parse().map_err(|_| CliError(format!("esh test: --timeout expects whole seconds, found {:?}", text)))?,
        None => 30,
    };
    let project = require_project()?;
    let filter = args.first().map(String::from);
    let mut tests: Vec<PathBuf> = std::fs::read_dir(project.root.join("tests"))
        .map(|entries| entries.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "esh")).collect())
        .unwrap_or_default();
    tests.sort();
    let roots = extra.roots(project.paths()?);
    let links_base = project.links.clone();
    let cflags: Vec<String> = project.cflags.iter().chain(&extra.cflags).cloned().collect();
    let run = TestRun {
        target: project.target(),
        roots: roots.clone(),
        links: &links_base,
        cflags: &cflags,
        cc: extra.cc.as_deref(),
        timeout,
        filter: filter.clone(),
        cache: !args.flag("no-cache"),
    };
    let (mut passed, mut failed) = (0, 0);
    let mut found = false;

    // Test blocks in the project's own sources.
    let sources = project.sources();
    if !project.freestanding && !sources.is_empty() {
        let mut files = sources.clone();
        if let Some(entry) = &project.entry {
            files.retain(|f| f != entry);
            files.insert(0, entry.clone());
        }
        if let Some((code, links)) = compile_tests(&files, &[project.root.join("src")], &run.roots)? {
            found = true;
            let (p, f) = run.run_blocks("src", &code, links, false)?;
            passed += p;
            failed += f;
        }
    }

    for test in &tests {
        let stem = test.file_stem().unwrap().to_string_lossy().into_owned();
        // A file with test blocks is a test runner; filtering is by test name.
        let blocks = match compile_tests(std::slice::from_ref(test), std::slice::from_ref(test), &run.roots) {
            Ok(blocks) => blocks,
            Err(problem) => {
                failed += 1;
                println!("test {} ... {}\n  {}", stem, paint_on(Stream::Out, "FAILED", "31"), problem.0);
                continue;
            }
        };
        if let Some((code, links)) = blocks {
            found = true;
            // A filter that names the file runs all of its tests.
            let whole_file = filter.as_ref().is_some_and(|filter| stem.contains(filter.as_str()));
            let (p, f) = run.run_blocks(&format!("tests_{}", stem), &code, links, whole_file)?;
            passed += p;
            failed += f;
            continue;
        }
        if filter.as_ref().is_some_and(|filter| !stem.contains(filter.as_str())) {
            continue;
        }
        found = true;
        let output = project.target().join("tests").join(format!("{}{}", stem, EXE));
        let outcome: CliResult<Result<(), String>> = (|| {
            let (code, links) = compile_esh(test, false, &roots, false)?;
            let links = unique(links.into_iter().chain(links_base.iter().cloned()));
            compile_c(&code, &output, &CBuild { release: false, freestanding: false, links: &links, cflags: &cflags, cc: extra.cc.as_deref() })?;
            let Some((status, stdout, stderr)) = run_captured(&output, &[], Duration::from_secs(timeout))? else {
                return Ok(Err(format!("timed out after {}s", timeout)));
            };
            if status != 0 {
                let detail = if stderr.trim().is_empty() { String::new() } else { format!(": {}", stderr.trim()) };
                return Ok(Err(format!("exit code {}{}", status, detail)));
            }
            let expected_file = test.with_extension("out");
            if expected_file.exists() {
                let expected = read_text(&expected_file)?;
                if stdout != expected {
                    return Ok(Err(format!("output differs\n  expected: {}\n  actual:   {}", debug_str(&expected), debug_str(&stdout))));
                }
            }
            Ok(Ok(()))
        })();
        let reason = match outcome {
            Ok(Ok(())) => None,
            Ok(Err(reason)) => Some(reason),
            Err(problem) => Some(problem.0),
        };
        match reason {
            None => {
                passed += 1;
                println!("test {} ... {}", stem, paint_on(Stream::Out, "ok", "32"));
            }
            Some(reason) => {
                failed += 1;
                println!("test {} ... {}\n  {}", stem, paint_on(Stream::Out, "FAILED", "31"), reason);
            }
        }
    }
    if !found {
        warning("no tests found: add test blocks to src/ or tests/*.esh");
        return Ok(0);
    }
    let verdict = if failed == 0 { paint_on(Stream::Out, "ok", "32") } else { paint_on(Stream::Out, "FAILED", "31") };
    println!("\ntest result: {}. {} passed; {} failed", verdict, passed, failed);
    Ok(if failed > 0 { 1 } else { 0 })
}

fn cmd_fetch(raw: &[String]) -> CliResult<i32> {
    let args = parse_args("fetch", raw, &[Opt("update", &["--update"], false)], 0, false)?;
    let project = require_project()?;
    let update = args.flag("update");
    let paths = project::resolve_dependencies(&project, update)?;
    let git_count = project.dependencies.iter().filter(|(_, d)| matches!(d, project::Dependency::Git { .. })).count();
    status(
        if update { "Updated" } else { "Fetched" },
        &format!(
            "{} dependency package root(s) ({} direct git dependencies); lock file: {}",
            paths.len() - project.own_paths.len(),
            git_count,
            LOCKFILE
        ),
    );
    Ok(0)
}

fn cmd_add(raw: &[String]) -> CliResult<i32> {
    let args = parse_args("add", raw, &[], 2, false)?;
    let [name, source] = args.positional.as_slice() else {
        return Err(CliError("usage: esh add <name> <source>  (\"../path\", \"github:owner/repo\", or \"github:owner/repo@v1.0\")".into()));
    };
    let project = require_project()?;
    if project.dependencies.iter().any(|(n, _)| n == name) {
        return Err(CliError(format!("{:?} is already a dependency", name)));
    }
    if !valid_name(name) {
        return Err(CliError(format!("invalid dependency name {:?}: use letters, digits, _ and -", name)));
    }
    project::parse_dependency(name, &crate::toml::Value::Str(source.clone()))?;
    let manifest = project.root.join(MANIFEST);
    let original = read_text(&manifest)?;
    let line = format!("{} = {}", name, crate::toml::quote(source));
    let mut lines: Vec<String> = original.split('\n').map(str::to_string).collect();
    let text = match lines.iter().position(|l| l.trim_end() == "[dependencies]") {
        Some(index) => {
            lines.insert(index + 1, line);
            lines.join("\n")
        }
        None => format!("{}\n\n[dependencies]\n{}\n", original.trim_end_matches('\n'), line),
    };
    write_text(&manifest, &text)?;
    let resolved = Project::load(&project.root).and_then(|p| project::resolve_dependencies(&p, false));
    if let Err(problem) = resolved {
        write_text(&manifest, &original)?; // leave esh.toml untouched on failure
        return Err(problem);
    }
    status("Added", &format!("{} = {}", name, source));
    Ok(0)
}

fn cmd_clean(raw: &[String]) -> CliResult<i32> {
    parse_args("clean", raw, &[], 0, false)?;
    let project = require_project()?;
    let target = project.target();
    if target.exists() {
        std::fs::remove_dir_all(&target).map_err(|e| io_error("cannot remove", &target, e))?;
        status("Removed", &target.display().to_string());
    }
    Ok(0)
}

fn cmd_emit_c(raw: &[String]) -> CliResult<i32> {
    let args = parse_args("emit-c", raw, &[OUTPUT, FREESTANDING, PATH], 1, false)?;
    let extra = Extra::from(&args);
    let output = args.value("output").map(PathBuf::from);
    let (code, _) = match args.first() {
        Some(file) => {
            let path = Path::new(file);
            refuse_overwrite(path, output.as_deref())?;
            let owner = find_project(resolve(path).parent().unwrap_or(Path::new(".")))?;
            let roots = extra.roots(match &owner {
                Some(owner) => owner.paths()?,
                None => Vec::new(),
            });
            compile_esh(path, args.flag("freestanding"), &roots, false)?
        }
        None => {
            let project = require_project()?;
            let entry = project.entry.clone().ok_or_else(|| CliError("a library has no entry file; pass a .esh file".into()))?;
            compile_esh(&entry, project.freestanding || args.flag("freestanding"), &extra.roots(project.paths()?), false)?
        }
    };
    match output {
        Some(output) => write_text(&output, &code)?,
        None => {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(code.as_bytes());
        }
    }
    Ok(0)
}

/// (package name, one-line summary) for every directory under std/.
fn std_packages() -> Vec<(String, String)> {
    let root = crate::toolchain_root();
    let mut files = Vec::new();
    project::walk_esh(&root.join("std"), &mut files);
    let mut directories: Vec<PathBuf> = files.iter().filter_map(|f| f.parent().map(Path::to_path_buf)).collect();
    directories.sort();
    directories.dedup();
    directories
        .into_iter()
        .map(|directory| {
            let name = directory.strip_prefix(&root).unwrap_or(&directory).components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join(".");
            let dir_name = directory.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // Prefer `<dir>.esh` (the package overview), then other files alphabetically.
            let mut here: Vec<&PathBuf> = files.iter().filter(|f| f.parent() == Some(directory.as_path())).collect();
            here.sort_by_key(|f| (f.file_stem().map(|s| s.to_string_lossy() != dir_name.as_str()), f.file_name().map(|n| n.to_os_string())));
            let summary = here
                .iter()
                .find_map(|file| {
                    let text = std::fs::read_to_string(file).ok()?;
                    for line in text.lines().skip(1) {
                        let line = line.trim();
                        if line.starts_with('#') || line.starts_with("//") {
                            let summary = line.trim_start_matches(['#', '/', ' ']).trim().to_string();
                            return (!summary.is_empty()).then_some(summary);
                        }
                        if !line.is_empty() {
                            return None;
                        }
                    }
                    None
                })
                .unwrap_or_default();
            (name, summary)
        })
        .collect()
}

fn cmd_std(raw: &[String]) -> CliResult<i32> {
    parse_args("std", raw, &[], 0, false)?;
    for (name, summary) in std_packages() {
        println!("{} {}", paint_on(Stream::Out, &format!("{:<18}", name), "1;36"), summary);
    }
    println!("\nstd version {} at {}", crate::VERSION, crate::toolchain_root().join("std").display());
    Ok(0)
}

fn toolchain_git(args: &[&str], check: bool) -> CliResult<String> {
    let root = crate::toolchain_root();
    let result = Command::new("git").arg("-C").arg(&root).args(args).stdin(Stdio::null()).output();
    match result {
        Ok(result) if result.status.success() || !check => Ok(String::from_utf8_lossy(&result.stdout).trim().to_string()),
        Ok(result) => Err(CliError(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&result.stderr).trim()))),
        Err(e) if !check => {
            let _ = e;
            Ok(String::new())
        }
        Err(e) => Err(CliError(format!("cannot run git: {}", e))),
    }
}

fn toolchain_description() -> String {
    let root = crate::toolchain_root();
    if !root.join(".git").exists() || which("git").is_none() {
        return format!("esh {}", crate::VERSION);
    }
    let revision = toolchain_git(&["rev-parse", "--short", "HEAD"], false).unwrap_or_default();
    let branch = toolchain_git(&["rev-parse", "--abbrev-ref", "HEAD"], false).unwrap_or_default();
    let channel = match branch.as_str() {
        "nightly" => "nightly".to_string(),
        "HEAD" | "" => "stable".to_string(),
        other => other.to_string(),
    };
    format!("esh {} ({} {})", crate::VERSION, channel, revision)
}

fn platform() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

fn cmd_version(raw: &[String]) -> CliResult<i32> {
    let args = parse_args("version", raw, &[Opt("verbose", &["-v", "--verbose"], false)], 0, false)?;
    println!("{}", toolchain_description());
    if args.flag("verbose") {
        println!("toolchain: {}", crate::toolchain_root().display());
        println!("platform:  {}", platform());
    }
    Ok(0)
}

/// Update the compiler and std (they ship together) from the git checkout.
/// The launcher rebuilds the compiler on its next run when sources changed.
fn cmd_update(raw: &[String]) -> CliResult<i32> {
    let args = parse_args("update", raw, &[Opt("channel", &["--channel"], true), Opt("check", &["--check"], false)], 0, false)?;
    let root = crate::toolchain_root();
    if !root.join(".git").exists() {
        return Err(CliError(format!("{} is not a git checkout; reinstall with the install script", root.display())));
    }
    if which("git").is_none() {
        return Err(CliError("git is required for `esh update`".into()));
    }
    if !toolchain_git(&["status", "--porcelain", "--untracked-files=no"], true)?.is_empty() {
        return Err(CliError(format!("the toolchain at {} has local changes; commit or stash them first", root.display())));
    }
    let channel = match args.value("channel") {
        Some(channel @ ("stable" | "nightly")) => Some(channel.to_string()),
        Some(other) => return Err(CliError(format!("esh update: --channel must be stable or nightly, found {:?}", other))),
        None => None,
    };
    let before = toolchain_description();
    status("Fetching", "latest toolchain");
    toolchain_git(&["fetch", "--tags", "--quiet", "origin"], true)?;
    let channel = channel.unwrap_or_else(|| match toolchain_git(&["rev-parse", "--abbrev-ref", "HEAD"], false).unwrap_or_default().as_str() {
        "HEAD" | "" => "stable".into(),
        branch => branch.to_string(),
    });
    if channel == "stable" {
        let tags = toolchain_git(&["tag", "--list", "v*", "--sort=-v:refname"], true)?;
        let Some(target) = tags.lines().find(|t| !t.is_empty()) else {
            return Err(CliError("no stable releases (v* tags) published yet; try `esh update --channel nightly`".into()));
        };
        if args.flag("check") {
            println!("latest stable: {}; installed: {}", target, before);
            return Ok(0);
        }
        toolchain_git(&["checkout", "--quiet", target], true)?;
    } else {
        if args.flag("check") {
            let behind = toolchain_git(&["rev-list", "--count", &format!("HEAD..origin/{}", channel)], false).unwrap_or_default();
            println!("{}: {} new commit(s); installed: {}", channel, if behind.is_empty() { "?" } else { &behind }, before);
            return Ok(0);
        }
        toolchain_git(&["checkout", "--quiet", &channel], true)?;
        toolchain_git(&["merge", "--ff-only", "--quiet", &format!("origin/{}", channel)], true)?;
    }
    let after = toolchain_description();
    status("Updated", &if before != after { format!("{} -> {}", before, after) } else { format!("{} (already up to date)", after) });
    Ok(0)
}

fn cmd_doctor(raw: &[String]) -> CliResult<i32> {
    parse_args("doctor", raw, &[], 0, false)?;
    let mut problems = 0;
    let mut report = |ok: bool, label: &str, detail: &str| {
        let mark = if ok { paint_on(Stream::Out, "ok", "32") } else { paint_on(Stream::Out, "missing", "31") };
        println!("[{}] {}: {}", mark, label, detail);
        if !ok {
            problems += 1;
        }
    };
    match find_c_compiler(None) {
        Ok(cc) => {
            let version = Command::new(&cc).arg("--version").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").to_string());
            report(true, "C compiler", &format!("{} ({})", cc, version.filter(|v| !v.is_empty()).unwrap_or_else(|| "unknown version".into())));
        }
        Err(_) => report(false, "C compiler", if IS_WINDOWS { "install LLVM/Clang or MinGW-w64" } else { "install clang or gcc" }),
    }
    report(which("git").is_some(), "git", "needed for `esh update` and git dependencies");
    let optional = |found: bool, label: &str, detail: &str| {
        let mark = if found { paint_on(Stream::Out, "ok", "32") } else { paint_on(Stream::Out, "optional", "33") };
        println!("[{}] {}: {}", mark, label, detail);
    };
    let cargo = which("cargo").is_some();
    optional(cargo, "cargo", if cargo { "found" } else { "not found (needed to rebuild esh after `esh update`)" });
    let sdl = which("pkg-config").is_some()
        && Command::new("pkg-config").args(["--exists", "sdl2"]).stdin(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    optional(sdl, "SDL2", if sdl { "found" } else { "not found (only needed for std.ui.window)" });
    println!("toolchain: {} at {}", toolchain_description(), crate::toolchain_root().display());
    println!("platform:  {}", platform());
    Ok(if problems > 0 { 1 } else { 0 })
}

// ----- entry point ------------------------------------------------------------------

const HELP: &str = "\
usage: esh [-V] <command> [options]

ESH toolchain: create, check, build, run, test, and update.

commands:
  new <name>        create a new project in a new directory (--bin, --lib, --gui, --kernel)
  init [name]       create a project in the current directory
  build [path]      compile a project folder (or one .esh file)
  run [path] [-- args]
                    build and run the project (or one .esh file)
  check [files]     type-check without building
  test [filter]     build and run tests/*.esh (compare with .out files)
  fetch             download git/GitHub dependencies (respects esh.lock)
  add <name> <src>  add a dependency to esh.toml
  clean             remove the target directory
  emit-c [file]     print the generated C
  std               list standard library packages
  update            update the compiler and std library
  version           print version information
  doctor            check that required tools are installed

build and run options:
  -r, --release     optimized build
  -o, --output PATH output path (single-file builds)
  --freestanding    no libc; emit an object file (build only)
  --cc CC           C compiler to use (default: $CC, cc, clang, gcc)
  -I, --path DIR    extra package root (repeatable)
  --cflag FLAG      extra C compiler flag (repeatable)

options:
  -V, --version     print the toolchain version
  -h, --help        show this help
";

fn command_help(command: &str) -> Option<&'static str> {
    Some(match command {
        "new" => "usage: esh new <name> [--bin | --lib | --gui | --kernel]\n\ncreate a new project in a new directory (default template: bin)\n",
        "init" => "usage: esh init [name] [--bin | --lib | --gui | --kernel]\n\ncreate a project in the current directory\n",
        "build" => "usage: esh build [path] [-r] [--freestanding] [-o OUTPUT] [--cc CC] [-I DIR] [--cflag FLAG]\n\ncompile a project folder (or one .esh file); default: the current project\n",
        "run" => "usage: esh run [path] [-r] [-o OUTPUT] [--cc CC] [-I DIR] [--cflag FLAG] [-- program args]\n\nbuild and run the project (or one .esh file); arguments after -- go to the program\n",
        "check" => "usage: esh check [files...] [--freestanding] [--lib] [-I DIR]\n\ntype-check without building; --lib: files are library code without main()\n",
        "test" => "usage: esh test [filter] [--timeout SECONDS]\n\nbuild and run tests/*.esh; a test passes when it exits 0 and its stdout matches <name>.out\n",
        "fetch" => "usage: esh fetch [--update]\n\ndownload git/GitHub dependencies (respects esh.lock); --update moves them to their newest matching commits\n",
        "add" => "usage: esh add <name> <source>\n\nsource: \"../path\", \"github:owner/repo\", or \"github:owner/repo@v1.0\"\n",
        "clean" => "usage: esh clean\n\nremove the target directory\n",
        "emit-c" => "usage: esh emit-c [file] [-o OUTPUT] [--freestanding] [-I DIR]\n\nprint the generated C\n",
        "std" => "usage: esh std\n\nlist standard library packages\n",
        "update" => "usage: esh update [--channel stable|nightly] [--check]\n\nupdate the compiler and std library\n",
        "version" => "usage: esh version [-v]\n\nprint version information\n",
        "doctor" => "usage: esh doctor\n\ncheck that required tools are installed\n",
        _ => return None,
    })
}

fn print_welcome() {
    println!("{}", paint_on(Stream::Out, "\n  E S H", "1;36"));
    println!("  A small language. Native power.\n");
    println!("  START       esh new hello     Create your next project");
    println!("  DEVELOP     esh check         Catch errors early");
    println!("              esh run           Build and launch");
    println!("              esh test          Run your tests");
    println!("  SHIP        esh build -r      Build with optimization");
    println!("  TOOLCHAIN   esh doctor        Check your setup\n");
    println!("  Try: esh new hello && cd hello && esh run\n");
    print!("{}", HELP);
}

pub fn main(argv: Vec<String>) -> i32 {
    let Some(command) = argv.first().map(String::as_str) else {
        print_welcome();
        return 0;
    };
    let rest = &argv[1..];
    match command {
        "-V" | "--version" => {
            println!("{}", toolchain_description());
            return 0;
        }
        "-h" | "--help" | "help" => {
            match rest.first().and_then(|c| command_help(c)) {
                Some(help) => print!("{}", help),
                None => print!("{}", HELP),
            }
            return 0;
        }
        _ => {}
    }
    let Some(help) = command_help(command) else {
        error(&format!("unknown command {:?}; run `esh --help` for the list", command));
        return 2;
    };
    // `-h` asks for help unless it is meant for the program (`esh run x.esh -- -h`).
    let before_dashes = rest.iter().take_while(|a| *a != "--");
    let wants_help = before_dashes.clone().any(|a| a == "-h" || a == "--help");
    if wants_help && (command != "run" || before_dashes.take(1).all(|a| a.starts_with('-'))) {
        print!("{}", help);
        return 0;
    }
    let result = match command {
        "new" => cmd_new(rest, false),
        "init" => cmd_new(rest, true),
        "build" => cmd_build(rest),
        "run" => cmd_run(rest),
        "check" => cmd_check(rest),
        "test" => cmd_test(rest),
        "fetch" => cmd_fetch(rest),
        "add" => cmd_add(rest),
        "clean" => cmd_clean(rest),
        "emit-c" => cmd_emit_c(rest),
        "std" => cmd_std(rest),
        "update" => cmd_update(rest),
        "version" => cmd_version(rest),
        "doctor" => cmd_doctor(rest),
        _ => unreachable!("command_help covers every command"),
    };
    match result {
        Ok(code) => code,
        Err(problem) => {
            report_failure(&problem);
            1
        }
    }
}

/// The `.esh` files directly in `dir`, as one fingerprint (a new or removed
/// file in a package folder changes what a program sees).
fn listing_hash(dir: &Path) -> String {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".esh"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    crate::sha1::hex(names.join("\n").as_bytes())
}

fn file_hash(path: &Path) -> Option<String> {
    std::fs::read(path).ok().map(|bytes| crate::sha1::hex(&bytes))
}

/// Whether the last successful `esh check` read exactly the same files.
fn check_cache_fresh(cache_file: &Path, header: &str) -> bool {
    let Ok(saved) = std::fs::read_to_string(cache_file) else { return false };
    let mut lines = saved.lines();
    if lines.next() != Some(header) {
        return false;
    }
    for line in lines {
        let mut parts = line.splitn(3, '\t');
        let (kind, path, hash) = (parts.next(), parts.next(), parts.next());
        let (Some(kind), Some(path), Some(hash)) = (kind, path, hash) else { return false };
        let current = match kind {
            "F" => file_hash(Path::new(path)),
            "D" => Some(listing_hash(Path::new(path))),
            _ => None,
        };
        if current.as_deref() != Some(hash) {
            return false;
        }
    }
    true
}

fn save_check_cache(cache_file: &Path, header: &str, files: &[PathBuf]) {
    let mut lines = vec![header.to_string()];
    let mut dirs: Vec<PathBuf> = Vec::new();
    for file in files {
        if let Some(hash) = file_hash(file) {
            lines.push(format!("F\t{}\t{}", file.display(), hash));
        }
        if let Some(dir) = file.parent() {
            if !dirs.iter().any(|d| d == dir) {
                dirs.push(dir.to_path_buf());
            }
        }
    }
    for dir in dirs {
        lines.push(format!("D\t{}\t{}", dir.display(), listing_hash(&dir)));
    }
    if let Some(parent) = cache_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(cache_file, lines.join("\n") + "\n");
}

/// Size and modification time of the running `esh`, so a rebuilt compiler
/// never reuses results from an older one.
fn compiler_fingerprint() -> String {
    std::env::current_exe()
        .and_then(std::fs::metadata)
        .map(|m| format!("{}:{:?}", m.len(), m.modified().ok()))
        .unwrap_or_default()
}
