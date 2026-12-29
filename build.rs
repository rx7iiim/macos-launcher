//! For the GNU toolchain only: links with LLD, because GNU ld writes a broken import
//! table from the import libraries that llvm-dlltool makes, and the program then
//! crashes at start.
//!
//! The gcc that ships with Rust ignores `-fuse-ld` and always runs a program named
//! `ld`, so the tools folder holds a copy of Rust's `rust-lld.exe` under that name.
//! `MENUBAR_TOOLS` names that folder; it is set in `.cargo/config.toml` (see setup.md).

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=MENUBAR_TOOLS");
    if std::env::var("TARGET").unwrap() != "x86_64-pc-windows-gnu" {
        return;
    }
    match std::env::var("MENUBAR_TOOLS") {
        Ok(tools) if std::path::Path::new(&tools).join("ld.exe").is_file() => {
            println!("cargo::rustc-link-arg=-B{tools}");
        }
        Ok(tools) => println!("cargo::error=There is no ld.exe in MENUBAR_TOOLS ({tools}); see setup.md"),
        Err(_) => println!("cargo::error=The GNU toolchain needs .cargo/config.toml; see setup.md"),
    }
}
