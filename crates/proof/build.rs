fn main() {
    // The proof has only the dark theme, so scroll bars must not follow the system theme.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("main.slint must compile");
}
