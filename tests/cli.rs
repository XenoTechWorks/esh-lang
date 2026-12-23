//! The `esh` project commands: new/init, check, build, run, test, clean,
//! dependencies (local and git, with esh.lock), templates, std, doctor.

mod common;

use common::*;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run_esh(dir: &Path, home: Option<&Path>, args: &[&str]) -> Output {
    let mut command = Command::new(esh_bin());
    command.args(args).current_dir(dir).env_remove("NO_COLOR");
    if let Some(home) = home {
        command.env("ESH_HOME", home);
    }
    command.output().unwrap()
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(status.status.success(), "git {:?}: {}", args, text(&status.stderr));
}

fn contains_seconds(haystack: &str, prefix: &str, suffix: &str) -> bool {
    haystack.lines().any(|line| {
        let Some(start) = line.find(prefix) else { return false };
        let rest = &line[start + prefix.len()..];
        let Some(end) = rest.find(suffix) else { return false };
        let number = &rest[..end];
        matches!(number.split_once('.'), Some((whole, frac)) if !whole.is_empty() && whole.chars().all(|c| c.is_ascii_digit()) && frac.len() == 2 && frac.chars().all(|c| c.is_ascii_digit()))
    })
}

#[test]
fn version() {
    let temp = TempDir::new("cli-version");
    let result = run_esh(temp.path(), None, &["--version"]);
    assert!(result.status.success());
    assert!(text(&result.stdout).starts_with("esh 0.1.0"), "{}", text(&result.stdout));
}

#[test]
fn new_check_build_run_test_clean() {
    let temp = TempDir::new("cli-flow");
    assert!(run_esh(temp.path(), None, &["new", "hello"]).status.success());
    let project = temp.path().join("hello");
    assert!(project.join("esh.toml").exists());
    assert!(run_esh(&project, None, &["check"]).status.success());
    let run = run_esh(&project, None, &["run"]);
    let stderr = text(&run.stderr);
    assert!(run.status.success(), "{}", stderr);
    assert_eq!(text(&run.stdout), "Hello from hello!\n");
    assert!(stderr.contains(&format!("hello@0.1.0\n  {}", project.display())), "{}", stderr);
    assert!(stderr.contains("debug / no optimization, debug symbols"));
    assert!(contains_seconds(&stderr, "-- build completed in ", " seconds --"), "{}", stderr);
    assert!(stderr.lines().any(|l| l.trim_start().len() > 19 && l.trim_start().as_bytes()[4] == b'-' && l.trim_start().as_bytes()[13] == b':'), "{}", stderr);
    assert!(stderr.contains("-- output --"));
    assert!(contains_seconds(&stderr, "-- program finished / ", " seconds --"), "{}", stderr);
    assert!(stderr.contains(&format!("launch  target/debug/hello{}", std::env::consts::EXE_SUFFIX)), "{}", stderr);

    let release = run_esh(&project, None, &["build", "--release"]);
    assert!(release.status.success(), "{}", text(&release.stderr));
    assert!(text(&release.stderr).contains("release / optimized"));
    assert!(project.join("target/release").join(format!("hello{}", std::env::consts::EXE_SUFFIX)).is_file());

    let tested = run_esh(&project, None, &["test"]);
    assert!(tested.status.success(), "{}{}", text(&tested.stdout), text(&tested.stderr));
    assert!(text(&tested.stdout).contains("1 passed; 0 failed"));
    fs::write(project.join("tests/broken.esh"), "func main() { print(3) }\n").unwrap();
    fs::write(project.join("tests/broken.out"), "4\n").unwrap();
    let failed = run_esh(&project, None, &["test"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(text(&failed.stdout).contains("1 passed; 1 failed"));
    let filtered = run_esh(&project, None, &["test", "smoke"]);
    assert!(text(&filtered.stdout).contains("1 passed; 0 failed"));

    assert!(run_esh(&project, None, &["clean"]).status.success());
    assert!(!project.join("target").exists());
    assert!(!run_esh(temp.path(), None, &["new", "hello"]).status.success());
}

#[test]
fn errors_are_reported_with_location() {
    let temp = TempDir::new("cli-errors");
    run_esh(temp.path(), None, &["new", "app"]);
    let project = temp.path().join("app");
    fs::write(project.join("src/main.esh"), "func main() {\n    let x: u8 = 300\n}\n").unwrap();
    let result = run_esh(&project, None, &["check"]);
    assert_eq!(result.status.code(), Some(1));
    let stderr = text(&result.stderr);
    assert!(stderr.contains("integer literal exceeds u8 range"), "{}", stderr);
    assert!(stderr.contains("main.esh:2:17"), "{}", stderr);
    assert!(stderr.contains("    let x: u8 = 300"), "{}", stderr);
    assert!(!stderr.contains("panicked"));
    let build = run_esh(&project, None, &["build"]);
    assert!(!build.status.success());
    assert!(!text(&build.stderr).contains("build completed"));
}

#[test]
fn build_project_folder() {
    let temp = TempDir::new("cli-folder");
    let dir = temp.path();
    assert!(run_esh(dir, None, &["new", "app"]).status.success());
    let project = dir.join("app");
    for (options, profile) in [(vec![], "debug"), (vec!["--release"], "release")] {
        let mut args = vec!["build"];
        args.extend(options);
        args.push("app");
        let result = run_esh(dir, None, &args);
        assert!(result.status.success(), "{}", text(&result.stderr));
        let executable = project.join("target").join(profile).join(format!("app{}", std::env::consts::EXE_SUFFIX));
        let run = Command::new(&executable).output().unwrap();
        assert_eq!(text(&run.stdout), "Hello from app!\n");
    }
    assert!(!dir.join("target").exists());
    assert!(run_esh(&project.join("src"), None, &["build"]).status.success());
    let missing = run_esh(dir, None, &["build", "missing"]);
    assert!(!missing.status.success());
    assert!(text(&missing.stderr).contains("build path not found"));
    fs::create_dir(project.join("empty")).unwrap();
    let invalid = run_esh(dir, None, &["build", project.join("empty").to_str().unwrap()]);
    assert!(!invalid.status.success());
    assert!(text(&invalid.stderr).contains("no esh.toml"));
    assert!(!run_esh(dir, None, &["build", "app", "-o", "app.exe"]).status.success());
    let run = run_esh(dir, None, &["run", "app"]);
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert_eq!(text(&run.stdout), "Hello from app!\n");
    let missing_file = run_esh(dir, None, &["run", "missing.esh"]);
    assert!(!missing_file.status.success());
    assert!(text(&missing_file.stderr).contains("file not found"));
}

#[test]
fn run_passes_program_arguments() {
    let temp = TempDir::new("cli-args");
    let script = temp.path().join("args.esh");
    fs::write(&script, "import std.env.*\nfunc main() {\n    print(arg_count())\n    print(arg(1))\n    print(arg(2))\n}\n").unwrap();
    let result = run_esh(temp.path(), None, &["run", "args.esh", "-v", "--", "-r"]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(text(&result.stdout), "3\n-v\n-r\n");
}

#[test]
fn library_dependency() {
    let temp = TempDir::new("cli-lib");
    let dir = temp.path();
    assert!(run_esh(dir, None, &["new", "shapes", "--lib"]).status.success());
    assert!(run_esh(&dir.join("shapes"), None, &["check"]).status.success());
    run_esh(dir, None, &["new", "app"]);
    let project = dir.join("app");
    let mut manifest = fs::read_to_string(project.join("esh.toml")).unwrap();
    manifest.push_str("shapes = \"../shapes\"\n");
    fs::write(project.join("esh.toml"), manifest).unwrap();
    fs::write(project.join("src/main.esh"), "import shapes.greeting\nfunc main() { print(greeting()) }\n").unwrap();
    let result = run_esh(&project, None, &["run"]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(text(&result.stdout), "Hello from shapes!\n");
    assert!(run_esh(dir, None, &["check", project.join("src/main.esh").to_str().unwrap()]).status.success());
}

#[test]
fn git_dependencies_and_lock() {
    if !have("git") {
        eprintln!("skipped: needs git");
        return;
    }
    let temp = TempDir::new("cli-git");
    let dir = temp.path();
    let home = dir.join("home");
    run_esh(dir, None, &["new", "shapes", "--lib"]);
    let library = dir.join("shapes");
    let source = library.join("src/shapes/shapes.esh");
    git(&library, &["init", "-q"]);
    git(&library, &["add", "-A"]);
    git(&library, &["commit", "-qm", "one"]);
    git(&library, &["tag", "v1.0"]);
    fs::write(&source, fs::read_to_string(&source).unwrap().replace("Hello from", "Hi from")).unwrap();
    git(&library, &["commit", "-qam", "two"]);

    run_esh(dir, None, &["new", "app"]);
    let project = dir.join("app");
    fs::write(project.join("src/main.esh"), "import shapes.greeting\nfunc main() { print(greeting()) }\n").unwrap();
    let url = format!("file://{}", library.display());
    let added = run_esh(&project, Some(&home), &["add", "shapes", "github:nobody/x"]);
    assert!(!added.status.success());
    let manifest_path = project.join("esh.toml");
    let manifest = fs::read_to_string(&manifest_path).unwrap();
    assert!(!manifest.split("[dependencies]").nth(1).unwrap().split('#').next().unwrap().contains("shapes"));

    fs::write(&manifest_path, manifest.replace("[dependencies]", &format!("[dependencies]\nshapes = {{ git = \"{}\", tag = \"v1.0\" }}", url))).unwrap();
    let pinned = run_esh(&project, Some(&home), &["run"]);
    assert_eq!(text(&pinned.stdout), "Hello from shapes!\n", "{}", text(&pinned.stderr));
    assert!(fs::read_to_string(project.join("esh.lock")).unwrap().contains("ref = \"v1.0\""));

    let manifest = fs::read_to_string(&manifest_path).unwrap();
    fs::write(&manifest_path, manifest.replace(", tag = \"v1.0\"", "")).unwrap();
    let latest = run_esh(&project, Some(&home), &["run"]);
    assert_eq!(text(&latest.stdout), "Hi from shapes!\n", "{}", text(&latest.stderr));
    assert!(run_esh(&project, Some(&home), &["fetch", "--update"]).status.success());
}

#[test]
fn templates_and_single_files() {
    let temp = TempDir::new("cli-templates");
    let dir = temp.path();
    assert!(run_esh(dir, None, &["new", "desk", "--gui"]).status.success());
    assert!(run_esh(&dir.join("desk"), None, &["check"]).status.success());
    assert!(run_esh(dir, None, &["new", "kern", "--kernel"]).status.success());
    let built = run_esh(&dir.join("kern"), None, &["build"]);
    assert!(built.status.success(), "{}", text(&built.stderr));
    assert!(dir.join("kern/target/debug/kern.o").exists());
    assert!(!run_esh(&dir.join("kern"), None, &["run"]).status.success());
    let script = dir.join("script.esh");
    fs::write(&script, "func main() { print(40 + 2) }\n").unwrap();
    let result = run_esh(dir, None, &["run", script.to_str().unwrap()]);
    assert_eq!(text(&result.stdout), "42\n", "{}", text(&result.stderr));
    assert!(text(&result.stderr).contains(&format!("script\n  {}", script.display())));
    assert!(text(&result.stderr).contains("-- output --"));
    assert!(!run_esh(dir, None, &["build"]).status.success());
    let init_dir = dir.join("later");
    fs::create_dir(&init_dir).unwrap();
    assert!(run_esh(&init_dir, None, &["init"]).status.success());
    assert!(fs::read_to_string(init_dir.join("esh.toml")).unwrap().contains("name = \"later\""));
}

#[test]
fn std_doctor_and_help() {
    let temp = TempDir::new("cli-std");
    let listing = run_esh(temp.path(), None, &["std"]);
    assert!(text(&listing.stdout).contains("std.collections"));
    assert!(text(&listing.stdout).contains("std.ui"));
    let doctor = run_esh(temp.path(), None, &["doctor"]);
    assert!(text(&doctor.stdout).contains("C compiler"));
    let help = run_esh(temp.path(), None, &["build", "--help"]);
    assert!(text(&help.stdout).starts_with("usage: esh build"));
    let unknown = run_esh(temp.path(), None, &["frobnicate"]);
    assert_eq!(unknown.status.code(), Some(2));
    let bad = run_esh(temp.path(), None, &["check", "--nope"]);
    assert!(text(&bad.stderr).contains("unrecognized option --nope"));
}

#[test]
fn welcome() {
    let temp = TempDir::new("cli-welcome");
    let result = run_esh(temp.path(), None, &[]);
    assert!(result.status.success());
    let stdout = text(&result.stdout);
    assert!(stdout.contains("E S H"));
    assert!(stdout.contains("esh new hello"));
    assert!(stdout.contains("esh run"));
    assert!(!stdout.contains('\x1b'));
}

#[test]
fn test_blocks_properties_and_cache() {
    let temp = TempDir::new("cli-test-blocks");
    assert!(run_esh(temp.path(), None, &["new", "blocks"]).status.success());
    let project = temp.path().join("blocks");
    fs::write(
        project.join("src/main.esh"),
        "func pages(rows: i64) -> i64 { return rows / 25 }\nfunc main() { print(pages(50)) }\n\
         test \"two pages\" {\n    assert pages(50) == 2\n}\n",
    )
    .unwrap();
    fs::write(
        project.join("tests/props.esh"),
        "import std.testing.*\nfunc pages(rows: i64) -> i64 { return rows / 25 }\n\
         test \"rows fit\" cases 200 {\n    let rows = any_int(0, 1000)\n    print(rows)\n    assert pages(rows) * 25 >= rows\n}\n\
         test \"trap\" {\n    let values = List<i64>()\n    print(values.get(1))\n}\n",
    )
    .unwrap();
    let failed = run_esh(&project, None, &["test"]);
    let out = text(&failed.stdout);
    assert_eq!(failed.status.code(), Some(1), "{}{}", out, text(&failed.stderr));
    assert!(out.contains("test two pages ... ok"), "{}", out);
    // Shrunk to the smallest failing input, then replayed with its output.
    assert!(out.contains("smallest failing input, replayed:\n1\n"), "{}", out);
    assert!(out.contains("assertion failed: pages(rows) * 25 >= rows (left: 0, right: 1)"), "{}", out);
    assert!(out.contains("test trap ... FAILED\n  list index out of bounds"), "{}", out);
    assert!(out.contains("2 passed; 2 failed"), "{}", out);

    fs::write(
        project.join("tests/props.esh"),
        "import std.testing.*\ntest \"rows fit\" cases 50 {\n    let rows = any_int(0, 1000)\n    assert (rows + 24) / 25 * 25 >= rows\n}\n",
    )
    .unwrap();
    let first = text(&run_esh(&project, None, &["test"]).stdout);
    assert!(first.contains("test rows fit ... ok\n"), "{}", first);
    let second = text(&run_esh(&project, None, &["test"]).stdout);
    assert!(second.contains("test rows fit ... ok (cached)"), "{}", second);
    let uncached = text(&run_esh(&project, None, &["test", "--no-cache"]).stdout);
    assert!(uncached.contains("test rows fit ... ok\n"), "{}", uncached);
    let filtered = text(&run_esh(&project, None, &["test", "two"]).stdout);
    assert!(filtered.contains("1 passed; 0 failed"), "{}", filtered);
}
