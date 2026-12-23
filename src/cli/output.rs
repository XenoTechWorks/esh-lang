//! Terminal output: colors (off when not a terminal or when NO_COLOR is set),
//! status lines, build headers, and diagnostics.

use std::io::{IsTerminal, Write};
use std::time::Instant;

#[derive(Clone, Copy)]
pub enum Stream {
    Out,
    Err,
}

pub fn use_color(stream: Stream) -> bool {
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    match stream {
        Stream::Out => std::io::stdout().is_terminal(),
        Stream::Err => std::io::stderr().is_terminal(),
    }
}

pub fn paint_on(stream: Stream, text: &str, code: &str) -> String {
    if use_color(stream) {
        format!("\x1b[{}m{}\x1b[0m", code, text)
    } else {
        text.to_string()
    }
}

/// Paint for stderr, where esh's own messages go.
pub fn paint(text: &str, code: &str) -> String {
    paint_on(Stream::Err, text, code)
}

pub fn status(verb: &str, message: &str) {
    eprintln!("{} {}", paint(&format!("[esh/{}]", verb.to_lowercase()), "1;36"), message);
}

pub fn error(message: &str) {
    eprintln!("{}: {}", paint("error", "1;31"), message);
}

pub fn warning(message: &str) {
    eprintln!("{}: {}", paint("warning", "1;33"), message);
}

pub fn finished_build(started: Instant) {
    eprintln!("{}", paint(&format!("  -- build completed in {:.2} seconds --", started.elapsed().as_secs_f64()), "1;32"));
    let _ = std::io::stderr().flush();
}

pub fn build_header(name: &str, location: &std::path::Path, release: bool) {
    let mode = if release { "release / optimized" } else { "debug / no optimization, debug symbols" };
    eprintln!("{}", paint(&format!("\n  {}", name), "1;36"));
    eprintln!("  {}", location.display());
    eprintln!("{}", paint(&format!("  {}\n  {}", mode, local_timestamp()), "2"));
}

/// Render a compile error with its source line and a caret.
pub fn render_diagnostic(message: &str, path: &std::path::Path, line: usize, column: usize, color: bool) -> String {
    let paint = |text: &str, code: &str| if color { format!("\x1b[{}m{}\x1b[0m", code, text) } else { text.to_string() };
    let mut out = format!("{}: {}\n", paint("error", "1;31"), message);
    out.push_str(&format!("  {} {}:{}:{}\n", paint("-->", "1;34"), path.display(), line, column));
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if let Some(source_line) = text.lines().nth(line.wrapping_sub(1)).filter(|_| line > 0) {
        let gutter = " ".repeat(line.to_string().len());
        let bar = paint("|", "1;34");
        out.push_str(&format!("{} {}\n", gutter, bar));
        out.push_str(&format!("{} {} {}\n", paint(&line.to_string(), "1;34"), bar, source_line));
        out.push_str(&format!("{} {} {}{}\n", gutter, bar, " ".repeat(column.saturating_sub(1)), paint("^", "1;31")));
    }
    out
}

/// `YYYY-MM-DD HH:MM:SS ZONE` in local time.
#[cfg(unix)]
pub fn local_timestamp() -> String {
    use std::os::raw::{c_char, c_long};
    // Opaque, generously sized `struct tm`; only libc reads its fields.
    #[repr(C, align(8))]
    struct Tm([u8; 128]);
    extern "C" {
        fn time(t: *mut c_long) -> c_long;
        fn localtime_r(t: *const c_long, out: *mut Tm) -> *mut Tm;
        fn strftime(s: *mut c_char, max: usize, format: *const c_char, tm: *const Tm) -> usize;
    }
    let mut buffer = [0u8; 64];
    let mut tm = Tm([0; 128]);
    // SAFETY: every pointer refers to a live local of adequate size, and the
    // format string is NUL-terminated.
    let written = unsafe {
        let now = time(std::ptr::null_mut());
        if localtime_r(&now, &mut tm).is_null() {
            0
        } else {
            strftime(buffer.as_mut_ptr().cast(), buffer.len(), c"%Y-%m-%d %H:%M:%S %Z".as_ptr(), &tm)
        }
    };
    if written == 0 {
        return utc_timestamp();
    }
    String::from_utf8_lossy(&buffer[..written]).into_owned()
}

#[cfg(not(unix))]
pub fn local_timestamp() -> String {
    utc_timestamp()
}

fn utc_timestamp() -> String {
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC", year, month, day, rest / 3600, rest % 3600 / 60, rest % 60)
}

/// Quote a command line for display (POSIX shell style).
pub fn shell_join(parts: &[String]) -> String {
    parts
        .iter()
        .map(|part| {
            if !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c)) {
                part.clone()
            } else {
                format!("'{}'", part.replace('\'', "'\"'\"'"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
