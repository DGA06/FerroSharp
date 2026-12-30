//! Gives the program file its icon and version information.

fn main() {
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
