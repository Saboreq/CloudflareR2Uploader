fn main() {
    // The self test finds controls by their role, which needs information that a release does not contain.
    let is_test_build = std::env::var_os("CARGO_FEATURE_TEST_BUILD").is_some();
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_debug_info(is_test_build);
    slint_build::compile_with_config("ui/main.slint", config).expect("main.slint must compile");
}
