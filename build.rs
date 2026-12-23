fn main() {
    println!("cargo::rerun-if-changed=assets/icon.ico");
    println!("cargo::rerun-if-changed=assets/app.manifest");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    // Libraries come only from Windows, never from the folder of the program.
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .set_manifest_file("assets/app.manifest")
        .set("ProductName", "Notepad.rs")
        .set("FileDescription", "Notepad.rs")
        .compile()
        .expect("the icon could not be added");
}
