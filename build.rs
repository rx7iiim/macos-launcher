//! Links with LLD: GNU ld writes a broken import table from the import libraries
//! that llvm-dlltool makes, and the program then crashes at start.
//!
//! The gcc that ships with Rust ignores `-fuse-ld` and always runs a program named
//! `ld`, so the tools folder holds a copy of Rust's `rust-lld.exe` under that name.

const TOOLS: &str = "D:/DevTools-OMEN/rust/tools";

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("TARGET").unwrap() == "x86_64-pc-windows-gnu" {
        println!("cargo::rustc-link-arg=-B{TOOLS}");
    }
}
