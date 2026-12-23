//! The C runtime embedded into every generated program.

const HEADERS_HOSTED: &str = include_str!("runtime/headers_hosted.h");
const HEADERS_FREESTANDING: &str = include_str!("runtime/headers_freestanding.h");
const HOSTED: &str = include_str!("runtime/hosted.c");
const FREESTANDING: &str = include_str!("runtime/freestanding.c");
const COMMON: &str = include_str!("runtime/common.c");
const FILE: &str = include_str!("runtime/file.c");
const TESTING: &str = include_str!("runtime/testing.c");

/// The test runner, added to programs built by `esh test`.
pub fn testing() -> &'static str {
    TESTING
}

pub fn hosted() -> String {
    [HEADERS_HOSTED, HOSTED, COMMON, FILE].join("\n")
}

/// `weak_panic` is a default `esh_panic` unless the program exports its own.
pub fn freestanding(weak_panic: &str) -> String {
    [HEADERS_FREESTANDING, &FREESTANDING.replace("@@WEAK_PANIC@@", weak_panic), COMMON].join("\n")
}
