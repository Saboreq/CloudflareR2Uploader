use std::env;

/// The icon the installer uses as well.
const ICON: &str = "../../installer/app.ico";
const MANIFEST: &str = "app.manifest";

fn main() {
    // The self test finds controls by their role, which needs information that a release does not contain.
    let is_test_build = env::var_os("CARGO_FEATURE_TEST_BUILD").is_some();
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_debug_info(is_test_build);
    slint_build::compile_with_config("ui/main.slint", config).expect("main.slint must compile");

    println!("cargo::rerun-if-changed={ICON}");
    println!("cargo::rerun-if-changed={MANIFEST}");
    if env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        // The versions come from Cargo.toml: 2.0.0.0 as a number and 2.0.0-rc.1 as text.
        winresource::WindowsResource::new()
            .set("ProductName", "Cloudflare R2 Uploader")
            .set("FileDescription", "Cloudflare R2 Uploader")
            .set("CompanyName", "Saboreq")
            .set("LegalCopyright", "Copyright (c) 2026 Saboreq")
            .set("OriginalFilename", "CloudflareR2Uploader.exe")
            .set("InternalName", "CloudflareR2Uploader")
            .set_icon(ICON)
            .set_manifest_file(MANIFEST)
            .compile()
            .expect("the resource compiler must be installed");
    }
}
