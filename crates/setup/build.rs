fn main() {
    // The same style and design tokens as Tidepool's window (DESIGN.md).
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/setup.slint", config).expect("Slint build failed");

    // Tidepool's icon (assets/tidepool.res, drawn by tools/make-icon.ps1), for
    // Explorer, shortcuts, the taskbar and the tray.
    let res = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/tidepool.res");
    println!("cargo:rerun-if-changed={}", res.display());
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
