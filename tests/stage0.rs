//! The compiler commands (`check`, `emit-c`, `build`, `run`) on real files:
//! packages, imports, the standard library, and freestanding builds.

mod common;

use common::*;
use std::fs;

#[test]
fn check_emit_build_run() {
    let source = root().join("examples/hello.esh");
    assert!(esh(["check".as_ref(), source.as_os_str()]).status.success());
    let emitted = esh(["emit-c".as_ref(), source.as_os_str()]);
    assert!(text(&emitted.stdout).contains("int main(int argc, char **argv)"));
    let temp = TempDir::new("esh space");
    let output = temp.path().join("hello world");
    let built = esh(["build".as_ref(), source.as_os_str(), "-o".as_ref(), output.as_os_str()]);
    assert!(built.status.success(), "{}", text(&built.stderr));
    let ran = std::process::Command::new(&output).output().unwrap();
    assert_eq!(text(&ran.stdout), "Hello from ʃ!\n");
    assert_eq!(text(&esh(["run".as_ref(), source.as_os_str()]).stdout), "Hello from ʃ!\n");
}

#[test]
fn source_is_not_overwritten() {
    let temp = TempDir::new("overwrite");
    let source = temp.path().join("input.esh");
    fs::write(&source, "func main() {}").unwrap();
    for command in ["emit-c", "build", "run"] {
        let result = esh([command.as_ref(), source.as_os_str(), "-o".as_ref(), source.as_os_str()]);
        assert!(!result.status.success());
        assert!(text(&result.stderr).contains("overwrite"), "{}", text(&result.stderr));
        assert_eq!(fs::read_to_string(&source).unwrap(), "func main() {}");
    }
}

#[test]
fn missing_source_and_compiler() {
    let result = esh(["check".as_ref(), root().join("missing.esh").as_os_str()]);
    assert!(!result.status.success());
    assert!(!text(&result.stderr).contains("panicked"));
    let result = esh(["run".as_ref(), root().join("examples/hello.esh").as_os_str(), "--cc".as_ref(), "/no/such/cc".as_ref()]);
    assert!(!result.status.success());
    assert!(!text(&result.stderr).contains("panicked"));
}

#[test]
fn java_style_packages() {
    let result = esh(["run".as_ref(), root().join("examples/packages/app/Main.esh").as_os_str()]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(text(&result.stdout), "7\n65\n");
    let temp = TempDir::new("packages");
    let dir = temp.path();
    fs::create_dir(dir.join("a")).unwrap();
    fs::create_dir(dir.join("b")).unwrap();
    fs::write(dir.join("a/Thing.esh"), "package a\nfunc value() -> i64 { return 1 }\n").unwrap();
    fs::write(dir.join("b/Thing.esh"), "package b\nfunc value() -> i64 { return 2 }\n").unwrap();
    let main = dir.join("main.esh");
    fs::write(&main, "import a.*\nimport b.*\nfunc main() { print(value()) }\n").unwrap();
    let ambiguous = esh(["check".as_ref(), main.as_os_str()]);
    assert!(!ambiguous.status.success());
    assert!(text(&ambiguous.stderr).contains("ambiguous"));
    fs::write(&main, "import a.*\nimport b.value\nfunc main() { print(value()) }\n").unwrap();
    let explicit = esh(["run".as_ref(), main.as_os_str()]);
    assert_eq!(text(&explicit.stdout), "2\n", "{}", text(&explicit.stderr));
    fs::write(dir.join("b/Wrong.esh"), "package c\nfunc other() {}\n").unwrap();
    let wrong = esh(["check".as_ref(), main.as_os_str()]);
    assert!(text(&wrong.stderr).contains("declares package"));
}

fn run_file(name: &str, source: &str) -> std::process::Output {
    let temp = TempDir::new("run-file");
    let path = temp.path().join(name);
    fs::write(&path, source).unwrap();
    esh_in(temp.path(), ["run".as_ref(), path.as_os_str()])
}

#[test]
fn std_library() {
    let result = run_file(
        "std_use.esh",
        r#"import std.math.*
import std.text.*
import std.bits.*
import std.mem.*
func main() {
    print(sqrt(81.0))
    print(is_alpha(65) && !is_digit(65))
    print(digit_value(102))
    print(count_ones(0xF0F0))
    print(align_up(4097, 4096))
    unsafe {
        let a = alloc<u8>(3)
        let b = alloc<u8>(3)
        fill(a, 9, 3)
        copy(b, a, 3)
        print(equal(a, b, 3))
        free(a)
        free(b)
    }
}
"#,
    );
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(text(&result.stdout), "9\ntrue\n15\n8\n8192\ntrue\n");
}

#[test]
fn std_collections() {
    let result = run_file(
        "collections.esh",
        r#"import std.collections.*
func main() {
    let mut ages = HashMap<str, i64>.new()
    ages.set("ana", 31)
    ages.set("ana", 32)
    ages.set("bo", 25)
    print(ages.get_or("ana", 0))
    print(ages.contains("zed"))
    let mut squares = HashMap<i64, i64>.new()
    for i in 0..500 { squares.set(i, i * i) }
    print(squares.get_or(499, 0))
    print(squares.len())
    let mut queue = Queue<i64>.new()
    for i in 0..20 { queue.push(i) }
    print(queue.pop())
    print(queue.len())
    let mut stack = Stack<str>.new()
    stack.push("top")
    print(stack.peek())
    let mut empty = Queue<i64>.new()
    print(empty.pop())
}
"#,
    );
    assert_eq!(text(&result.stdout), "32\nfalse\n249001\n500\n0\n19\ntop\n");
    assert!(text(&result.stderr).contains("queue is empty"));
}

#[test]
fn std_ui_widgets_and_screenshot() {
    let temp = TempDir::new("ui");
    let source = temp.path().join("ui_test.esh");
    fs::write(
        &source,
        r#"import std.ui.*
import std.ui.image.*
func main() {
    let mut ui = Ui.new(300, 200)
    ui.begin(Input.none())
    print(ui.button("Go"))
    ui.begin(Input.click(20, 20))
    print(ui.button("Go"))
    ui.begin(Input.click(20, 20))
    print(ui.checkbox("Check", false))
    ui.begin(Input.click(16 + 134, 40))
    let value = ui.slider("Level", 0.0, 0.0, 100.0)
    print(value > 45.0 && value < 55.0)
    print(ui.canvas.get(0, 0) == ui.theme.background)
    ui.canvas.fill_rect(5, 5, 2, 2, rgb(255, 0, 0))
    print(ui.canvas.get(6, 6) == 0xFFFF0000)
    save_bmp(&ui.canvas, "shot.bmp")
    save_ppm(&ui.canvas, "shot.ppm")
}
"#,
    )
    .unwrap();
    let result = esh_in(temp.path(), ["run".as_ref(), source.as_os_str()]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(text(&result.stdout), "false\ntrue\ntrue\ntrue\ntrue\ntrue\n");
    let bmp = fs::read(temp.path().join("shot.bmp")).unwrap();
    assert_eq!(&bmp[..2], b"BM");
    assert_eq!(u32::from_le_bytes([bmp[18], bmp[19], bmp[20], bmp[21]]), 300);
    assert_eq!(bmp.len(), 54 + 300 * 3 * 200);
    assert!(fs::read(temp.path().join("shot.ppm")).unwrap().starts_with(b"P6\n300 200\n255\n"));
}

#[test]
fn std_ui_window_headless() {
    let sdl = std::process::Command::new("pkg-config").args(["--exists", "sdl2"]).status().map(|s| s.success()).unwrap_or(false);
    if !sdl {
        eprintln!("skipped: SDL2 not installed");
        return;
    }
    assert!(esh(["check".as_ref(), root().join("examples/ui/demo.esh").as_os_str()]).status.success());
    let temp = TempDir::new("window");
    let source = temp.path().join("window_test.esh");
    fs::write(
        &source,
        r#"import std.ui.*
import std.ui.window.Window
func main() {
    let mut window = Window.open("test", 160, 120)
    let mut ui = Ui.new(160, 120)
    for frame in 0..3 {
        window.poll()
        ui.begin(window.input())
        ui.label("hi")
        window.present(&ui.canvas)
    }
    print("ok")
}
"#,
    )
    .unwrap();
    let result = std::process::Command::new(esh_bin())
        .args(["run".as_ref(), source.as_os_str()])
        .env("SDL_VIDEODRIVER", "dummy")
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(text(&result.stdout), "ok\n");
}

#[test]
fn freestanding_kernel_example() {
    let temp = TempDir::new("kernel");
    let object = temp.path().join("kernel.o");
    let kernel = root().join("examples/kernel/kernel.esh");
    let built = esh(["build".as_ref(), kernel.as_os_str(), "--freestanding".as_ref(), "-o".as_ref(), object.as_os_str()]);
    assert!(built.status.success(), "{}", text(&built.stderr));
    assert!(object.exists());
    let refused = esh(["run".as_ref(), kernel.as_os_str(), "--freestanding".as_ref()]);
    assert!(!refused.status.success());
}

#[test]
fn local_imports() {
    let temp = TempDir::new("imports");
    let dir = temp.path();
    fs::write(dir.join("math.esh"), "func twice(value: f64) -> f64 { return value * 2.0 }\n").unwrap();
    let source = dir.join("main.esh");
    fs::write(&source, "import \"math.esh\"\nfunc main() { print(twice(2.5)) }\n").unwrap();
    let result = esh(["run".as_ref(), source.as_os_str()]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(text(&result.stdout), "5\n");

    fs::write(dir.join("math.esh"), "func broken() -> f64 { return nope }\n").unwrap();
    let error = esh(["check".as_ref(), source.as_os_str()]);
    assert!(!error.status.success());
    assert!(text(&error.stderr).contains(&dir.join("math.esh").to_string_lossy().into_owned()), "{}", text(&error.stderr));
    assert!(text(&error.stderr).contains("unknown variable"));
    fs::write(dir.join("math.esh"), "func twice(value: f64) -> f64 { return value * 2.0 }\n").unwrap();

    fs::write(dir.join("a.esh"), "import \"b.esh\"\n").unwrap();
    fs::write(dir.join("b.esh"), "import \"a.esh\"\n").unwrap();
    fs::write(&source, "import \"a.esh\"\nfunc main() {}\n").unwrap();
    let cycle = esh(["check".as_ref(), source.as_os_str()]);
    assert!(!cycle.status.success());
    assert!(text(&cycle.stderr).contains("import cycle"));
}

#[test]
fn new_examples() {
    for (name, output) in [("oop", "circle area=13\nrect area=12\nana has 75\n"), ("dod", "alive after 4 frames: 2\n51966\n190\n84696351\n")] {
        let result = esh(["run".as_ref(), root().join("examples").join(format!("{}.esh", name)).as_os_str()]);
        assert!(result.status.success(), "{}", text(&result.stderr));
        assert_eq!(text(&result.stdout), output);
    }
}
