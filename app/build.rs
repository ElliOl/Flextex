// Windows: embed the app icon in the exe (Explorer, taskbar). Other targets: nothing to do.
fn main() {
    println!("cargo:rerun-if-changed=assets/flextex.rc");
    println!("cargo:rerun-if-changed=assets/flextex.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::env::var("OUT_DIR").unwrap();
    let obj = format!("{out}/flextex_icon.o");
    let windres = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") && cfg!(not(windows)) {
        "x86_64-w64-mingw32-windres"
    } else {
        "windres"
    };
    let ok = std::process::Command::new(windres)
        .args(["-i", "assets/flextex.rc", "-o", &obj, "--output-format=coff"])
        .current_dir(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("cargo:rustc-link-arg-bins={obj}");
    } else {
        println!("cargo:warning=windres failed: the exe will have no icon");
    }
}
