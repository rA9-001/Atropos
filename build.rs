fn main() {
    println!("cargo:rerun-if-changed=res");
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut manifest = std::fs::read_to_string("res/atropos.manifest").unwrap();
        // Cargo may not start programs that ask for administrator rights, so
        // `cargo run` and `cargo test` go without.
        if std::env::var("PROFILE").unwrap() == "debug" {
            manifest = manifest.replace("requireAdministrator", "asInvoker");
        }
        winresource::WindowsResource::new()
            .set("ProductName", "Atropos")
            .set("FileDescription", "Atropos")
            .set("LegalCopyright", "MIT License")
            .set_icon_with_id("res/atropos.ico", "1")
            .set_manifest(&manifest)
            .compile()
            .expect("could not compile the Windows resources");
    }
}
