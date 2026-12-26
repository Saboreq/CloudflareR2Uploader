//! Cloudflare R2 Uploader.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
mod app;
mod dialogs;
mod files;
mod files_in;
mod fonts;
mod inspector;
mod settings;
mod shell;
#[cfg(feature = "test-build")]
mod test_build;
mod toasts;
mod updates;
mod upload;

use uploader_core::paths::AppPaths;
use uploader_platform::{Launch, SingleInstance};

slint::include_modules!();

/// Where this copy of the app keeps its data, and what separates it from other copies.
struct Setup {
    paths: AppPaths,
    instance: Option<String>,
}

impl Setup {
    #[cfg(not(feature = "test-build"))]
    fn find() -> Result<Self, String> {
        Ok(Self {
            paths: uploader_platform::app_paths()?,
            instance: None,
        })
    }

    #[cfg(feature = "test-build")]
    fn find() -> Result<Self, String> {
        test_build::setup()
    }
}

fn main() {
    // Before anything else, because the preview process must not touch settings or windows.
    if inspector::worker::run_if_asked() {
        return;
    }
    if let Err(error) = run() {
        uploader_platform::dialogs::show_error(
            "Cloudflare R2 Uploader",
            &format!("The app could not start.\n\n{error}"),
        );
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let setup = Setup::find()?;
    let Some(instance) = SingleInstance::acquire(setup.instance.as_deref()) else {
        SingleInstance::signal(setup.instance.as_deref());
        return Ok(());
    };
    instance.listen(|| app::on_ui(|app| app.show_window()));

    uploader_core::format::set_decimal_separator(uploader_platform::locale::decimal_separator());
    fonts::prefer_installed(&mut slint::fontique_012::shared_collection());
    let app = app::App::new(setup.paths)?;
    app.start(Launch::from_arguments(std::env::args().skip(1)))
        .map_err(|error| error.to_string())?;
    #[cfg(feature = "test-build")]
    test_build::start(&app);
    let result = slint::run_event_loop_until_quit().map_err(|error| error.to_string());
    app.finish();
    result
}
