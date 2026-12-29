//! The tray icon, notifications, and updates.

use slint::winit_030::WinitWindowAccessor;
use uploader_platform::{
    test_updates::{Key, Reply, Server},
    update::Channel,
};

use super::*;
use crate::{RowState, Upload, updates::Progress};

impl SelfTest {
    fn change(&self, change: impl FnOnce(&mut Settings)) {
        assert!(self.app.change_settings(change));
    }

    fn last_notification(&self) -> String {
        let shown = self.app.notifications.shown.borrow();
        shown.last().cloned().unwrap_or_default()
    }

    /// Adds files and starts them. The window has to be open.
    async fn upload(&self, prefix: &str, files: &[(&str, usize)]) {
        self.until("the queue is free", || !self.app.upload.queue.is_running())
            .await;
        let window = self.window();
        let page = window.global::<Upload>();
        page.invoke_clear_completed();
        pause(300).await;
        page.invoke_set_prefix(prefix.into());
        let before = page.get_rows().row_count();
        let paths = files
            .iter()
            .map(|(name, size)| self.file(name, *size))
            .collect();
        self.app.add_paths(paths);
        self.until("the files are in the queue", || {
            page.get_can_upload() && page.get_rows().row_count() != before
        })
        .await;
        page.invoke_upload_all();
    }

    fn slow_down(&self, bytes_per_second: usize) {
        self.server.set_faults(Faults {
            bytes_per_second: bytes_per_second as u64,
            rules: Vec::new(),
        });
    }

    async fn some_parts_are_sent(&self) {
        self.until("some parts are uploaded", || {
            let rows = self.window().global::<Upload>().get_rows();
            rows.iter()
                .any(|row| row.state == RowState::Active && row.fraction > 0.2)
        })
        .await;
    }

    pub async fn tray_page(&self) {
        self.hide_and_show().await;
        self.finished_uploads().await;
        self.pause_while_hidden().await;
        self.close_while_uploading().await;
        self.minimise().await;
        self.updates().await;
    }

    async fn hide_and_show(&self) {
        let tray = self.app.tray_icon();
        assert!(tray.get_window_visible() && !tray.get_uploading() && !tray.get_can_upload());
        assert_eq!(tray.get_summary(), "No uploads are running");
        let size = slint::PhysicalSize::new(1000, 640);
        self.window().window().set_size(size);
        self.until("the window has another size", || {
            self.window().window().size() == size
        })
        .await;
        pause(200).await;
        tray.invoke_hide();
        self.until("the tray hides the window", || self.app.window().is_none())
            .await;
        assert!(!tray.get_window_visible());
        tray.invoke_open_page(Page::Upload);
        self.until("the tray opens the window in its old size", || {
            self.app
                .window()
                .is_some_and(|window| window.window().size() == size)
        })
        .await;
        assert!(tray.get_window_visible());
        // Listening to Windows starts a moment after the icon was created.
        self.until("Windows accepts a notification", || {
            uploader_platform::notifications::show("Test", "Shown by the self test.", false)
        })
        .await;
    }

    async fn finished_uploads(&self) {
        let tray = self.app.tray_icon();
        let shown = || self.app.notifications.shown.borrow().len();
        let before = shown();
        self.upload("tray/", &[("seen.bin", 1000)]).await;
        self.until("the upload ended", || !self.app.upload.queue.is_running())
            .await;
        pause(300).await;
        assert_eq!(shown(), before, "nothing is shown while the window is open");

        self.slow_down(200_000);
        self.upload(
            "tray/",
            &[("secret-1.bin", 400_000), ("secret-2.bin", 400_000)],
        )
        .await;
        self.app.hide_window();
        self.until("the tray says what happens", || {
            tray.get_uploading() && tray.get_summary().starts_with("Uploading, ")
        })
        .await;
        self.until("a notification reports the whole run", || {
            self.last_notification() == "Transfer completed: 2 files were uploaded."
        })
        .await;
        assert_eq!(shown(), before + 1);
        self.app.show_window();

        let denied = Fault::Error {
            status: 403,
            code: "AccessDenied".to_owned(),
        };
        self.server.set_faults(Faults {
            bytes_per_second: 200_000,
            rules: vec![Rule::new("PutObject", denied).times(1)],
        });
        self.upload("tray/", &[("bad.bin", 400_000), ("good.bin", 400_000)])
            .await;
        self.app.hide_window();
        self.until("a notification reports the failure", || {
            self.last_notification() == "Transfer failed: 1 of 2 files could not be uploaded."
        })
        .await;
        self.app.show_window();
        self.server.set_faults(Faults::default());
        let names = ["secret", "good", "bad.bin"];
        let shown = self.app.notifications.shown.borrow();
        assert!(
            !shown
                .iter()
                .any(|text| names.iter().any(|name| text.contains(name)))
        );
    }

    async fn pause_while_hidden(&self) {
        let queue = &self.app.upload.queue;
        let tray = self.app.tray_icon();
        self.change(|settings| settings.continue_transfers_while_minimized = false);
        self.slow_down(4 << 20);
        self.upload("tray/", &[("large.bin", 60 << 20)]).await;
        self.some_parts_are_sent().await;
        self.app.hide_window();
        assert!(queue.is_paused(), "hiding pauses the queue");
        self.until("the tray offers to resume", || tray.get_paused())
            .await;
        self.app.show_window();
        assert!(!queue.is_paused(), "showing resumes it");

        self.app.pause_or_resume();
        self.app.hide_window();
        self.app.show_window();
        assert!(queue.is_paused(), "what the user paused stays paused");
        self.app.pause_or_resume();

        self.app.hide_window();
        assert!(queue.is_paused());
        tray.invoke_pause_or_resume();
        self.until("the user can resume in the tray", || !queue.is_paused())
            .await;
        self.app.show_window();
        assert!(!queue.is_paused());
        self.change(|settings| settings.continue_transfers_while_minimized = true);
    }

    /// The large file is still being uploaded.
    async fn close_while_uploading(&self) {
        self.change(|settings| settings.close_to_tray = false);
        let close = || {
            let window = self.window();
            window.window().dispatch_event(WindowEvent::CloseRequested);
        };
        close();
        self.until("closing hides the window while files are uploaded", || {
            self.app.window().is_none()
        })
        .await;
        assert!(self.app.upload.queue.is_running());
        assert!(self.last_notification().starts_with("Still running: "));
        self.app.show_window();
        self.change(|settings| settings.close_to_tray = true);
        self.server.set_faults(Faults::default());
        self.until("the large file is uploaded", || {
            !self.app.upload.queue.is_running()
        })
        .await;
    }

    async fn minimise(&self) {
        // The display of the Linux test has nothing that minimises windows.
        if !cfg!(windows) {
            return;
        }
        // Like the button in the title bar, without telling Slint.
        let minimize = || {
            let window = self.window();
            window
                .window()
                .with_winit_window(|window| window.set_minimized(true));
        };
        self.change(|settings| settings.minimize_to_tray = false);
        minimize();
        self.until("a minimised window counts as hidden", || {
            !self.app.tray_icon().get_window_visible()
        })
        .await;
        assert!(self.app.window().is_some());
        self.app.show_window();
        self.until("the window is back", || self.app.is_window_visible())
            .await;
        self.change(|settings| settings.minimize_to_tray = true);
        pause(300).await;
        let size = self.window().window().size();
        minimize();
        self.until("minimising moves the app to the tray", || {
            self.app.window().is_none()
        })
        .await;
        self.app.show_window();
        self.until("the window opens in its old size", || {
            self.window().window().size() == size
        })
        .await;
    }

    async fn updates(&self) {
        let app = &self.app;
        app.set_update_channel(None);
        app.check_for_updates(false);
        assert_eq!(app.update_progress(), Progress::Unknown);
        app.check_for_updates(true);
        let text = "This build has no update channel configured.";
        assert_eq!(app.update_progress(), Progress::Failed(text.to_owned()));

        let server = Server::start();
        let key = Key::generate();
        // Windows has this for certain, so it must not go unnoticed there.
        if !uploader_platform::signature::is_valid_public_key(&key.public()) {
            assert!(
                std::env::var_os("WINEPREFIX").is_some(),
                "keys cannot be read"
            );
            self.say("SKIPPED: Wine cannot check signatures, so updates were not tested.");
            return;
        }
        let setup = vec![7; 300_000];
        let mut manifest = server.manifest("99.0.0", &setup);
        app.set_update_channel(Channel::new(server.source(&key)));
        // Without a signature nothing is offered.
        server.publish(&manifest, &setup);
        app.check_for_updates(true);
        self.until(
            "an unsigned manifest is refused",
            || matches!(app.update_progress(), Progress::Failed(text) if text.contains("security")),
        )
        .await;
        key.sign(&mut manifest);
        server.publish(&manifest, &setup);
        app.check_for_updates(false);
        self.until("a signed update is available", || {
            matches!(app.update_progress(), Progress::Available { version, .. } if version == "99.0.0")
        })
        .await;
        assert_eq!(
            self.last_notification(),
            "Update available: Cloudflare R2 Uploader 99.0.0 is ready to download."
        );
        // Without a click nothing was downloaded.
        assert!(
            !server
                .requests()
                .iter()
                .any(|request| request.contains("Setup"))
        );

        server.set(
            "/releases/Setup.exe",
            Reply::ok(setup.clone()).slowly(300_000),
        );
        app.download_update();
        self.until("the download shows its progress", || {
            matches!(app.update_progress(), Progress::Downloading { fraction, .. } if fraction > 0.3)
        })
        .await;
        let asks = || self.dialog_is("Install update now?");
        self.until("the app asks before it installs", asks).await;
        self.shot("update-ready").await;
        let ready = Progress::Ready {
            version: "99.0.0".to_owned(),
        };
        assert_eq!(app.update_progress(), ready);
        self.answer(1, "", false);

        // An upload is more important than an update.
        self.slow_down(4 << 20);
        self.upload("tray/", &[("larger.bin", 40 << 20)]).await;
        self.some_parts_are_sent().await;
        app.install_update();
        self.until("the app asks again", asks).await;
        self.answer(0, "", false);
        self.until("the app asks about the upload", || {
            self.dialog_is("Cancel the uploads?")
        })
        .await;
        self.answer(2, "", false);
        pause(500).await;
        assert!(app.upload.queue.is_running() && app.dialog_title().is_none());
        assert_eq!(app.update_progress(), ready);
        self.server.set_faults(Faults::default());
        self.until("the upload is done", || !app.upload.queue.is_running())
            .await;

        // This file is no program, so starting it fails and the app stays open.
        app.install_update();
        self.until("the app asks a third time", asks).await;
        self.answer(0, "", false);
        let failed = || self.dialog_is("Update could not start");
        self.until("a failed start is reported", failed).await;
        self.answer(0, "", false);
        assert_eq!(app.update_progress(), ready);

        let path = app
            .paths
            .update_dir()
            .join("CloudflareR2Uploader-v99.0.0-Setup.exe");
        self.until("the last question is gone", || app.dialog_title().is_none())
            .await;
        self.until("the last attempt has ended", || !app.is_installing_update())
            .await;
        // The app keeps the file locked until it is done with it.
        self.until("the installer can be changed", || {
            fs::write(&path, vec![8; setup.len()]).is_ok()
        })
        .await;
        app.install_update();
        self.until("the app asks a last time", asks).await;
        self.answer(0, "", false);
        self.until("a changed installer is refused", failed).await;
        self.shot("update-refused").await;
        self.answer(0, "", false);
        assert!(matches!(app.update_progress(), Progress::Available { .. }));
        app.set_update_channel(None);
    }
}
