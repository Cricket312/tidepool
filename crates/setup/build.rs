fn main() {
    // The same style and design tokens as Tidepool's window (DESIGN.md).
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/setup.slint", config).expect("Slint build failed");
}
