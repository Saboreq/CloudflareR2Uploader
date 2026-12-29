//! The test program. None of this is part of a normal build.
//!
//! Usage: `CloudflareR2Uploader --demo`, or `--self-test <folder for screenshots>`.
//! `--end-session --background` proves that the app ends when Windows or an installer says so.
//! `R2_TEST_DATA` is the data folder and is required, so that a test can never touch the real one.
//! `R2_TEST_INSTANCE` separates this copy from others.

use std::{
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use fake_r2::{
    ACCESS_KEY, BUCKET, FakeR2, SECRET_KEY,
    faults::{Fault, Faults, Rule},
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{
    ComponentHandle, Model, Timer,
    platform::{Key, WindowEvent},
};
use uploader_core::{
    credentials::{CredentialSet, Credentials},
    logging::Log,
    paths::AppPaths,
    settings::{BucketProfile, Settings, SettingsStore},
};
use uploader_platform::CredentialFile;

use crate::{MainWindow, Page, Setup, Shell, Theme, app::App};

mod activity;
mod drops;
mod files;
mod settings;
mod tray;
mod upload;

const DATA: &str = "R2_TEST_DATA";
const INSTANCE: &str = "R2_TEST_INSTANCE";

thread_local! {
    static SERVER: std::cell::OnceCell<Rc<FakeR2>> = const { std::cell::OnceCell::new() };
}

fn argument(name: &str) -> Option<Option<String>> {
    let mut arguments = std::env::args().skip_while(|argument| argument != name);
    arguments.next()?;
    Some(arguments.next())
}

pub use drops::drag_files;

pub fn setup() -> Result<Setup, String> {
    let data = std::env::var_os(DATA)
        .filter(|folder| !folder.is_empty())
        .ok_or(format!(
            "This is a test program. Set {DATA} to an empty folder."
        ))?;
    let paths = AppPaths::new(PathBuf::from(data));
    if ["--demo", "--self-test", "--end-session"]
        .iter()
        .any(|name| argument(name).is_some())
    {
        start_server(&paths)?;
    }
    let instance = std::env::var(INSTANCE).unwrap_or_else(|_| "test".to_owned());
    Ok(Setup {
        paths,
        instance: Some(instance),
    })
}

/// Starts a server with example objects and writes settings for it.
fn start_server(paths: &AppPaths) -> Result<(), String> {
    let error = |error: std::io::Error| error.to_string();
    // Lasts as long as the program.
    let runtime = Box::leak(Box::new(tokio::runtime::Runtime::new().map_err(error)?));
    let server = runtime.block_on(FakeR2::start(0));
    let server = server.map_err(error)?;
    fake_r2::samples::fill(&server);
    fs::create_dir_all(paths.root()).map_err(error)?;
    let log = Log::new(paths.log_dir(), 1);
    let store = SettingsStore::new(paths.settings_file());
    let (mut settings, _) = store.load(&log);
    // The port is another one each time.
    let profile = BucketProfile {
        id: "0f0f0f0f-0000-4000-8000-000000000001".to_owned(),
        account_id: "0123456789abcdef0123456789abcdef".to_owned(),
        bucket_name: BUCKET.to_owned(),
        custom_endpoint: server.endpoint(),
        public_base_url: "https://cdn.example.com".to_owned(),
        ..Default::default()
    };
    let mut broken = profile.clone();
    broken.id = "0f0f0f0f-0000-4000-8000-000000000002".to_owned();
    broken.bucket_name = "missing-bucket".to_owned();
    let mut credentials = CredentialSet::default();
    for profile in [&profile, &broken] {
        credentials.set(&profile.id, Credentials::new(ACCESS_KEY, SECRET_KEY));
    }
    settings.active_bucket_profile_id = profile.id.clone();
    settings.bucket_profiles = vec![profile, broken];
    settings.remember_credentials = true;
    settings.multipart_threshold_mib = Settings::default().multipart_threshold_mib.min(8);
    settings.part_size_mib = 5;
    store.save(&mut settings).map_err(error)?;
    let file = CredentialFile::new(paths.credentials_file());
    file.save(&credentials).map_err(error)?;
    SERVER.with(|cell| cell.set(Rc::new(server)).ok());
    Ok(())
}

pub fn start(app: &Rc<App>) {
    #[cfg(windows)]
    if argument("--end-session").is_some() {
        end_session(app);
        return;
    }
    let Some(folder) = argument("--self-test") else {
        return;
    };
    let folder = PathBuf::from(folder.unwrap_or_else(|| "screenshots".to_owned()));
    let app = app.clone();
    // Not with `App::spawn`, because a failed check has to end the program.
    let _ = slint::spawn_local(async move {
        let test = SelfTest {
            server: SERVER.with(|server| server.get().unwrap().clone()),
            app,
            folder,
            expected_panics: Default::default(),
        };
        fs::create_dir_all(&test.folder).unwrap();
        test.run().await;
        let panics = crate::app::PANICS.with(|panics| panics.get());
        assert_eq!(panics, test.expected_panics.get(), "see the log");
        test.say("Everything worked.");
        test.app.exit();
    });
}

/// The app has to end by itself, without a window and with credentials it must forget.
#[cfg(windows)]
fn end_session(app: &Rc<App>) {
    let app = app.clone();
    let _ = slint::spawn_local(async move {
        assert!(app.window().is_none(), "start this with --background");
        app.change_settings(|settings| settings.forget_credentials_on_exit = true);
        assert!(app.paths.credentials_file().exists());
        pause(3000).await;
        uploader_platform::notifications::end_session_later();
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(10));
            eprintln!("FAILED, the app did not end with the session");
            std::process::exit(1);
        });
    });
}

/// Uses the real app like a person would, against the server above, and saves what it looks like.
struct SelfTest {
    app: Rc<App>,
    server: Rc<FakeR2>,
    folder: PathBuf,
    expected_panics: std::cell::Cell<usize>,
}

async fn pause(milliseconds: u64) {
    let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
    Timer::single_shot(Duration::from_millis(milliseconds), move || {
        let _ = sender.send(());
    });
    let _ = receiver.await;
}

impl SelfTest {
    fn say(&self, text: &str) {
        println!("{text}");
        // A release build has no console.
        let path = self.folder.join("self-test.txt");
        let file = fs::File::options().create(true).append(true).open(path);
        std::io::Write::write_all(&mut file.unwrap(), format!("{text}\n").as_bytes()).unwrap();
    }

    fn window(&self) -> MainWindow {
        self.app.window().expect("the window is open")
    }

    async fn until(&self, what: &str, condition: impl Fn() -> bool) {
        let start = Instant::now();
        while !condition() {
            if start.elapsed() > Duration::from_secs(30) {
                self.say(&format!("FAILED, this never happened: {what}"));
                if self.app.window().is_some() {
                    self.shot("failure").await;
                }
                std::process::exit(1);
            }
            pause(20).await;
        }
        self.say(&format!("ok: {what}"));
    }

    fn press(&self, key: impl Into<slint::SharedString>) {
        let text = key.into();
        let window = self.window();
        let pressed = WindowEvent::KeyPressed { text: text.clone() };
        window.window().dispatch_event(pressed);
        window
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }

    fn snapshot(&self) -> Vec<u8> {
        self.window()
            .window()
            .take_snapshot()
            .unwrap()
            .as_bytes()
            .to_vec()
    }

    /// The old app needed 81 MB in both states. The bucket of the fake server is part of this process, so
    /// call this only while it holds little.
    async fn check_memory(&self, state: &str) {
        pause(3000).await;
        let megabytes = uploader_platform::memory::private_bytes() as f64 / (1024.0 * 1024.0);
        self.say(&format!("Private memory {state}: {megabytes:.1} MB"));
        assert!(megabytes < 80.0, "{state}");
        #[cfg(windows)]
        assert!(megabytes > 1.0, "the memory could not be read");
    }

    /// Fails for controls that a screen reader could only call "button".
    fn check_names(&self, page: &str) {
        let window = self.window();
        let needs_name = |element: &ElementHandle| {
            matches!(
                element.accessible_role(),
                Some(
                    AccessibleRole::Button
                        | AccessibleRole::Checkbox
                        | AccessibleRole::Combobox
                        | AccessibleRole::Switch
                        | AccessibleRole::Tab
                        | AccessibleRole::TextInput
                )
            )
        };
        let query = ElementQuery::from_root(&window).match_descendants();
        let found = query.match_predicate(needs_name).find_all();
        let name = |element: &ElementHandle| {
            let label = element.accessible_label().unwrap_or_default();
            (element.accessible_role(), label.to_string())
        };
        let names: Vec<_> = found.iter().map(name).collect();
        let unnamed: Vec<_> = names.iter().filter(|(_, name)| name.is_empty()).collect();
        assert!(unnamed.is_empty(), "{page}: {unnamed:?} of {names:?}");
        assert!(names.len() > 4, "{page}: found only {names:?}");
        self.say(&format!(
            "ok: {} controls have names on {page}",
            names.len()
        ));
    }

    /// Presses Tab and checks that something visible changes each time.
    async fn tab(&self, times: usize) {
        for index in 0..times {
            let before = self.snapshot();
            self.press(Key::Tab);
            pause(30).await;
            assert!(
                before != self.snapshot(),
                "nothing shows the focus after Tab {}",
                index + 1
            );
        }
    }

    async fn shot(&self, name: &str) {
        pause(150).await;
        let window = self.window();
        let theme = window.global::<Theme>();
        let before = theme.get_dark();
        for (is_dark, suffix) in [(true, "dark"), (false, "light")] {
            theme.set_dark(is_dark);
            pause(150).await;
            let image = window.window().take_snapshot().unwrap();
            let path = self.folder.join(format!("{name}-{suffix}.png"));
            save_png(&path, image.width(), image.height(), image.as_bytes());
        }
        theme.set_dark(before);
    }

    /// At the smallest size the window can have.
    async fn small_shot(&self, name: &str) {
        let window = self.window();
        let before = window.window().size();
        let smallest = slint::LogicalSize::new(900.0, 560.0);
        window.window().set_size(smallest);
        self.shot(name).await;
        self.tab(30).await;
        window.window().set_size(before);
        pause(150).await;
    }

    fn file(&self, name: &str, size: usize) -> PathBuf {
        let path = self.app.paths.root().join("sample files").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![7; size]).unwrap();
        path
    }

    fn dialog_is(&self, title: &str) -> bool {
        self.app.dialog_title().as_deref() == Some(title)
    }

    fn answer(&self, button: i32, text: &str, option: bool) {
        let window = self.window();
        let dialogs = window.global::<crate::Dialogs>();
        dialogs.invoke_closed(button, text.into(), option);
    }

    async fn panics_and_shortcuts(&self) {
        use crate::files_in::Shortcut;
        let app = self.app.clone();
        self.app.spawn(async move {
            app.run(async { panic!("expected: in a worker") }).await;
        });
        crate::app::guarded(|| panic!("expected: in a callback"));
        self.expected_panics.set(2);
        let toasts = self.window().global::<crate::Toasts>().get_items();
        self.until("both panics became messages", || {
            use slint::Model;
            let is_about = |toast: crate::Toast| toast.text.starts_with("Something went wrong");
            toasts
                .iter()
                .filter(|toast| is_about(toast.clone()))
                .count()
                == 2
        })
        .await;
        while let Some(toast) = slint::Model::row_data(&toasts, 0) {
            self.window()
                .global::<crate::Toasts>()
                .invoke_dismiss(toast.id);
        }

        let app = &self.app;
        app.use_shortcut(Shortcut::Page(Page::Activity));
        assert!(self.window().global::<Shell>().get_page() == Page::Activity);
        app.tell(crate::dialogs::Dialog::message("A question", ""));
        self.until("a dialog is open", || self.dialog_is("A question"))
            .await;
        app.use_shortcut(Shortcut::Page(Page::Upload));
        app.use_shortcut(Shortcut::Settings);
        assert!(app.page() == Page::Activity && !app.are_settings_open());
        self.answer(0, "", false);
        self.until("it is closed", || app.dialog_title().is_none())
            .await;
        app.use_shortcut(Shortcut::Page(Page::Upload));
        assert!(app.page() == Page::Upload);
        self.say("ok: shortcuts change pages, but not behind a dialog");
    }

    /// `--only <page>` runs one part.
    async fn run(&self) {
        let only = argument("--only").flatten();
        let wants = |page: &str| only.as_deref().is_none_or(|only| only == page);
        self.until("the header says Connected", || {
            self.window().global::<Shell>().get_connection_text() == "Connected"
        })
        .await;
        self.check_memory("with the window open").await;
        self.app.hide_window();
        self.check_memory("in the tray").await;
        self.app.show_window();
        // Not part of the whole test, because it needs a desktop with a mouse of its own.
        if only.as_deref() == Some("drops") {
            self.real_drops().await;
        }
        self.panics_and_shortcuts().await;
        if wants("upload") {
            self.upload_page().await;
        }
        if wants("files") {
            self.app.show_page(Page::Files);
            self.files_page().await;
        }
        if wants("activity") {
            self.app.show_page(Page::Activity);
            self.activity_page().await;
        }
        if wants("settings") {
            self.settings_page().await;
        }
        if wants("tray") {
            self.app.show_page(Page::Upload);
            self.tray_page().await;
        }
    }
}

fn save_png(path: &Path, width: u32, height: u32, rgba: &[u8]) {
    let mut encoder = png::Encoder::new(fs::File::create(path).unwrap(), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(rgba)
        .unwrap();
}
