//! Finds the languages and gives the program file its icon and version.

use std::path::Path;

fn main() {
    languages();
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .set("FileDescription", "FerroSharp")
            .set("ProductName", "FerroSharp")
            .set("LegalCopyright", "Copyright (c) 2026 DGA06, MIT License")
            .compile()
            .expect("the Windows SDK is installed");
    }
}

/// Every file in `lang` becomes part of the program, see `src/i18n.rs`.
fn languages() {
    println!("cargo:rerun-if-changed=lang");
    let dir = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("lang");
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .expect("the folder lang exists")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    let entries: String = files
        .iter()
        .map(|path| {
            let code = path.file_stem().unwrap().to_str().unwrap();
            format!("    ({code:?}, include_str!({path:?})),\n")
        })
        .collect();
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("languages.rs");
    let code = format!("const FILES: &[(&str, &str)] = &[\n{entries}];\n");
    std::fs::write(out, code).unwrap();
}
