//! Standard library corpus: each tests/std/<name>.esh must print <name>.out.

mod common;

use common::*;
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

/// Programs that need arguments, input, or a POSIX shell; tested separately.
const INTERACTIVE: &[&str] = &["io_env"];

fn build(program: &std::path::Path, output: &std::path::Path) {
    let built = esh(["build".as_ref(), program.as_os_str(), "-o".as_ref(), output.as_os_str()]);
    assert!(built.status.success(), "{}: {}", program.display(), text(&built.stderr));
}

#[test]
fn corpus() {
    let corpus = root().join("tests/std");
    let mut programs: Vec<_> = fs::read_dir(&corpus)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().map(|e| e == "esh").unwrap_or(false))
        .filter(|p| !INTERACTIVE.contains(&p.file_stem().unwrap().to_str().unwrap()))
        .collect();
    programs.sort();
    assert!(!programs.is_empty(), "no std corpus programs found");
    let temp = TempDir::new("corpus");
    for program in programs {
        let executable = temp.path().join(program.file_stem().unwrap());
        build(&program, &executable);
        let run = Command::new(&executable).current_dir(temp.path()).stdin(Stdio::null()).output().unwrap();
        assert!(run.status.success(), "{}: {}", program.display(), text(&run.stderr));
        let expected = fs::read_to_string(program.with_extension("out")).unwrap();
        assert_eq!(text(&run.stdout), expected, "{}", program.display());
    }
}

#[cfg(unix)]
#[test]
fn io_env_process() {
    let temp = TempDir::new("io-env");
    let executable = temp.path().join("io_env");
    build(&root().join("tests/std/io_env.esh"), &executable);
    let mut child = Command::new(&executable)
        .args(["--name", "ada", "--mode=fast", "-v"])
        .env("ESH_TEST_VAR", "set value")
        .env_remove("ESH_TEST_MISSING")
        .current_dir(temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"first\r\nsecond\n\nlast").unwrap();
    let run = child.wait_with_output().unwrap();
    assert!(run.status.success(), "{}", text(&run.stderr));
    let expected = fs::read_to_string(root().join("tests/std/io_env.out")).unwrap();
    assert_eq!(text(&run.stdout), expected);
}
