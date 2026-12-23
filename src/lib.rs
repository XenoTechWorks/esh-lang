//! The ESH compiler: ESH source -> checked C11.
//!
//! ESH never uses a garbage collector: owned values are freed deterministically
//! at scope exit, and manual memory is available inside `unsafe` blocks.

pub mod ast;
pub mod borrowck;
pub mod cli;
pub mod codegen;
pub mod compiler;
pub mod error;
pub mod lexer;
pub mod moves;
pub mod loader;
pub mod parser;
pub mod runtime;
pub mod sha1;
pub mod sums;
pub mod lists;
pub mod services;
pub mod testing;
pub mod toml;
pub mod views;

use std::path::{Path, PathBuf};

use compiler::Compiler;
use error::EshError;
use loader::Loader;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The directory that contains `std/` (and `VERSION`). Checked in order:
/// `$ESH_TOOLCHAIN`, the directories above the running executable, and the
/// source checkout this binary was built from.
pub fn toolchain_root() -> PathBuf {
    if let Some(root) = std::env::var_os("ESH_TOOLCHAIN") {
        return PathBuf::from(root);
    }
    let looks_like_root = |dir: &Path| dir.join("std").is_dir() && dir.join("VERSION").is_file();
    if let Ok(exe) = std::env::current_exe() {
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        for dir in exe.ancestors().skip(1) {
            if looks_like_root(dir) {
                return dir.to_path_buf();
            }
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Compile a source string with no file of its own (used by tests).
pub fn compile_source(source: &str, freestanding: bool, roots: &[PathBuf]) -> Result<String, EshError> {
    let mut loader = Loader::new(roots, toolchain_root());
    let root = loader.load_source(source)?;
    let mut compiler = Compiler::new(loader.modules.clone(), root, freestanding, false);
    Ok(compiler.compile()?)
}

/// Compile a root file plus its imports; returns (C code, libraries to link).
pub fn build_program(path: &Path, freestanding: bool, roots: &[PathBuf], library: bool) -> Result<(String, Vec<String>), EshError> {
    build_program_files(path, freestanding, roots, library).map(|(code, links, _)| (code, links))
}

/// Like `build_program`, also returning every source file that was read.
pub fn build_program_files(
    path: &Path,
    freestanding: bool,
    roots: &[PathBuf],
    library: bool,
) -> Result<(String, Vec<String>, Vec<PathBuf>), EshError> {
    let mut loader = Loader::new(roots, toolchain_root());
    let root = loader.load_root(path)?;
    let files: Vec<PathBuf> = loader.modules.iter().filter_map(|m| m.path.clone()).collect();
    let mut compiler = Compiler::new(loader.modules.clone(), root, freestanding, library);
    let code = compiler.compile()?;
    Ok((code, compiler.links.clone(), files))
}

/// Compile the `test` blocks of `files` (the first is the root) into a test
/// runner program. Tests come from files under `own` (and `files` themselves).
/// None if there are no tests.
pub fn build_tests(files: &[PathBuf], own: &[PathBuf], roots: &[PathBuf]) -> Result<Option<(String, Vec<String>)>, EshError> {
    let mut loader = Loader::new(roots, toolchain_root());
    let root = loader.load_root(&files[0])?;
    for file in &files[1..] {
        loader.load_also(file)?;
    }
    let own: Vec<PathBuf> = own.iter().map(|p| p.canonicalize().unwrap_or_else(|_| p.clone())).collect();
    let wanted: Vec<PathBuf> = files.iter().map(|p| p.canonicalize().unwrap_or_else(|_| p.clone())).collect();
    let paths: std::collections::HashSet<PathBuf> = loader
        .modules
        .iter()
        .filter_map(|m| m.path.clone())
        .filter(|p| wanted.contains(p) || own.iter().any(|dir| p.starts_with(dir)))
        .collect();
    if !testing::has_tests(&loader.modules, &paths) {
        return Ok(None);
    }
    let mut compiler = Compiler::new(loader.modules.clone(), root, false, false);
    compiler.test_paths = Some(paths);
    let code = compiler.compile()?;
    Ok(Some((code, compiler.links.clone())))
}

/// Compile a source string in test mode (used by the compiler's own tests).
pub fn compile_tests_source(source: &str, roots: &[PathBuf]) -> Result<String, EshError> {
    let mut loader = Loader::new(roots, toolchain_root());
    let root = loader.load_source(source)?;
    let mut compiler = Compiler::new(loader.modules.clone(), root, false, false);
    compiler.test_paths = Some(Default::default());
    Ok(compiler.compile()?)
}

/// Run `work` on a thread with a large stack: the compiler recurses over
/// deeply nested source.
pub fn with_big_stack<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(work)
        .expect("spawn compiler thread")
        .join()
        .expect("compiler thread panicked")
}

/// Format a diagnostic like `file:line:col: error: message`, then the line and a caret.
pub fn format_error(error: &EshError, fallback_path: &Path, fallback_source: &str) -> String {
    match error {
        EshError::Compile(error) => {
            let token = &error.token;
            let path = token.source.as_deref().map(PathBuf::from).unwrap_or_else(|| fallback_path.to_path_buf());
            let mut out = format!("{}:{}:{}: error: {}\n", path.display(), token.line, token.column, error.message);
            let text = std::fs::read_to_string(&path).unwrap_or_else(|_| fallback_source.to_string());
            let lines: Vec<&str> = text.lines().collect();
            if token.line > 0 && token.line <= lines.len() {
                out.push_str(lines[token.line - 1]);
                out.push('\n');
                out.push_str(&" ".repeat(token.column.saturating_sub(1)));
                out.push_str("^\n");
            }
            out
        }
        EshError::Other(message) => format!("esh: error: {}\n", message),
    }
}
