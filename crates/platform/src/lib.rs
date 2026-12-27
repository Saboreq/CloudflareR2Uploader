//! Windows features used by the app.
//!
//! Other systems get stand-ins with the same names, so that the rest of the app can be built and tested
//! there. They are never released.

#[cfg_attr(windows, path = "windows/mod.rs")]
#[cfg_attr(not(windows), path = "other.rs")]
mod imp;
pub mod proxy;
#[cfg(any(test, feature = "test-build"))]
pub mod test_updates;
pub mod update;

pub use imp::*;

/// Why saved credentials are not available. Saving in this state could lose those of other buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// The file exists but cannot be read now, for example because it is locked.
    Unreadable,
    /// The file belongs to another Windows user or is damaged.
    Undecryptable,
}

/// How the program was started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    Show,
    /// Only the tray icon, as the startup entry asks for.
    Background,
}

impl Launch {
    pub fn from_arguments(arguments: impl IntoIterator<Item = String>) -> Self {
        let mut arguments = arguments.into_iter();
        if arguments.any(|argument| argument.eq_ignore_ascii_case("--background")) {
            Self::Background
        } else {
            Self::Show
        }
    }
}

/// What Windows tells the app through its tray icon and the hidden window behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    NotificationClicked,
    /// The right mouse button is down. The menu opens when it is released.
    MenuRequested,
    MenuOpened,
    MenuClosed,
    /// Any system setting changed, for example the light or dark colours.
    SettingsChanged,
    /// The user logs off, Windows shuts down, or an installer needs the app to close. The program may be
    /// ended as soon as the handler returns.
    SessionEnding,
}

/// The command of the startup entry. It must stay as it is, because 1.x compares it as text.
pub fn startup_command(executable: &str) -> String {
    format!("\"{}\" --background", executable.replace('"', ""))
}

/// Copies that are not installed must not register themselves, because their folder comes and goes.
#[cfg_attr(not(windows), allow(dead_code))]
fn may_start_with_windows(executable: &str) -> bool {
    let path = executable.replace('/', "\\").to_lowercase();
    !cfg!(feature = "test-build")
        && ![r"\target\debug\", r"\target\release\"]
            .iter()
            .any(|folder| path.contains(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_choose_the_launch() {
        let launch = |list: &[&str]| Launch::from_arguments(list.iter().map(|s| (*s).to_owned()));
        assert_eq!(launch(&[]), Launch::Show);
        assert_eq!(launch(&["--show"]), Launch::Show);
        assert_eq!(launch(&["x", "--BACKGROUND"]), Launch::Background);
    }

    #[test]
    fn the_startup_command_is_quoted() {
        let command = startup_command(r"C:\Program Files\App\App.exe");
        assert_eq!(command, r#""C:\Program Files\App\App.exe" --background"#);
    }
    #[test]
    #[cfg(not(feature = "test-build"))]
    fn only_installed_copies_start_with_windows() {
        assert!(may_start_with_windows(
            r"C:\Users\a\AppData\Local\Programs\CloudflareR2Uploader\CloudflareR2Uploader.exe"
        ));
        assert!(!may_start_with_windows(
            r"C:\src\target\Release\CloudflareR2Uploader.exe"
        ));
        assert!(!may_start_with_windows(
            "C:/src/target/debug/CloudflareR2Uploader.exe"
        ));
    }
}
