//! The `esh` command. Everything lives in the library (`esh::cli`).

fn main() {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    std::process::exit(esh::cli::main(args));
}
