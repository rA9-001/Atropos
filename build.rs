fn main() {
    println!("cargo:rerun-if-changed=res");
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new()
            .set("ProductName", "Atropos")
            .set("FileDescription", "Atropos")
            .set("LegalCopyright", "MIT License")
            .set_icon_with_id("res/atropos.ico", "1")
            .set_manifest_file("res/atropos.manifest")
            .compile()
            .expect("could not compile the Windows resources");
    }
}
