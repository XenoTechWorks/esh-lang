//! Helpers shared by the integration tests. Standard library only.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The `esh` binary built for this test run.
pub fn esh_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_esh"))
}

/// A temporary directory removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> TempDir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("esh-test-{}-{}-{}", label, std::process::id(), id));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir(std::fs::canonicalize(path).unwrap())
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Compile `source` with the library, build it with `cc -pedantic-errors`, and run it.
pub fn run_source(source: &str) -> Output {
    let code = esh::compile_source(source, false, &[]).unwrap_or_else(|e| panic!("compile failed: {}\n{}", e, source));
    let temp = TempDir::new("native");
    let (cfile, binary) = (temp.path().join("test.c"), temp.path().join("test"));
    std::fs::write(&cfile, code).unwrap();
    let built = Command::new("cc")
        .args(["-std=c11", "-pedantic-errors", "-O2"])
        .arg(&cfile)
        .arg("-o")
        .arg(&binary)
        .arg("-lm")
        .output()
        .expect("run cc");
    assert!(built.status.success(), "cc failed:\n{}", text(&built.stderr));
    Command::new(&binary).stdin(Stdio::null()).output().unwrap()
}

pub fn expect_output(source: &str, expected: &str) {
    let result = run_source(source);
    assert!(result.status.success(), "program failed:\n{}\n{}", text(&result.stderr), source);
    assert_eq!(text(&result.stdout), expected, "source:\n{}", source);
}

pub fn expect_trap(source: &str, message: &str) {
    let result = run_source(source);
    assert_eq!(result.status.code(), Some(1), "expected a runtime error for:\n{}", source);
    assert!(text(&result.stderr).contains(message), "expected {:?} in {:?} for:\n{}", message, text(&result.stderr), source);
}

pub fn compile_freestanding_c(code: &str) {
    let temp = TempDir::new("freestanding");
    let cfile = temp.path().join("k.c");
    std::fs::write(&cfile, code).unwrap();
    let built = Command::new("cc")
        .args(["-std=c11", "-pedantic-errors", "-ffreestanding", "-nostdlib", "-c"])
        .arg(&cfile)
        .arg("-o")
        .arg(temp.path().join("k.o"))
        .output()
        .unwrap();
    assert!(built.status.success(), "{}", text(&built.stderr));
}

/// Run the `esh` binary with arguments.
pub fn esh<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    // Each run gets its own working folder: single-file builds write
    // target/ there, and parallel tests must not share one.
    let work = TempDir::new("cwd");
    Command::new(esh_bin()).args(args).current_dir(work.path()).stdin(Stdio::null()).output().unwrap()
}

pub fn esh_in<I, S>(dir: &Path, args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    Command::new(esh_bin()).args(args).current_dir(dir).stdin(Stdio::null()).output().unwrap()
}

pub fn have(program: &str) -> bool {
    Command::new("sh").arg("-c").arg(format!("command -v {} >/dev/null 2>&1", program)).status().map(|s| s.success()).unwrap_or(false)
}
