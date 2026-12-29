//! The Upload page, and dialogs in general.

use std::cell::Cell;

use super::*;
use crate::{Folders, RowState, Upload, UploadRow};

impl SelfTest {
    pub fn rows(&self) -> Vec<UploadRow> {
        self.window().global::<Upload>().get_rows().iter().collect()
    }

    fn row(&self, name: &str) -> UploadRow {
        let named = |row: &UploadRow| {
            format!("{}{}", row.stem, row.tail).trim_start_matches('\u{200E}') == name
        };
        self.rows().into_iter().find(named).expect(name)
    }

    pub async fn upload_page(&self) {
        let window = self.window();
        let page = window.global::<Upload>();
        let shell = window.global::<Shell>();
        self.until("the header says Connected", || {
            shell.get_connection_text() == "Connected"
        })
        .await;
        self.shot("upload-empty").await;
        page.set_dragging(true);
        self.shot("upload-empty-drag").await;
        page.set_dragging(false);
        self.choosing_a_folder().await;

        // A failure, a conflict, slow parts, and names in several scripts.
        page.invoke_set_prefix("assets/builds".into());
        self.server
            .put("assets/builds/installer-banner.png", "older");
        let denied = Fault::Error {
            status: 403,
            code: "AccessDenied".to_owned(),
        };
        self.server.set_faults(Faults {
            bytes_per_second: 3 << 20,
            rules: vec![Rule::new("PutObject", denied).times(1)],
        });
        let files = [
            ("release-notes.md", 2_300),
            ("installer-banner.png", 412_000),
            ("app-1.7.5-win-x64.zip", 90 << 20),
            ("报告-最终版本-2026.pdf", 90_000),
            ("отчёт-за-год.docx", 70_000),
            ("تقرير-نهائي.txt", 9_000),
            (
                "a very long file name that does not fit into the row of a small window because somebody described everything in it, version 12.7.391-final.tar.gz",
                1_000,
            ),
        ];
        let paths = files.map(|(name, size)| self.file(name, size));
        self.app.add_paths(paths.to_vec());
        self.until("all files are in the queue", || {
            self.rows().len() == files.len()
        })
        .await;
        assert!(page.get_can_upload() && !page.get_running());
        page.invoke_show_editor(true);
        self.shot("upload-destination").await;
        page.invoke_show_editor(false);

        page.invoke_upload_all();
        self.until("the question about the existing object appears", || {
            self.dialog_is("This object already exists")
        })
        .await;
        self.until("the first file failed", || {
            self.row("release-notes.md").state == RowState::Failed
        })
        .await;
        self.shot("dialog-exists").await;
        self.answer(0, "", false);
        self.until("some parts are uploaded", || {
            (0.3..0.9).contains(&self.row("app-1.7.5-win-x64.zip").fraction)
        })
        .await;
        self.shot("upload-running").await;

        // Another bucket does not take over what is queued for this one.
        let shell = window.global::<Shell>();
        shell.invoke_select_bucket(1);
        assert_eq!(page.get_destination(), "missing-bucket/assets/builds/");
        let is_kept = self.rows().iter().all(|row| {
            let item = self.app.upload.queue.item(row.id as u64);
            item.is_some_and(|item| item.bucket == "test-bucket")
        });
        assert!(is_kept, "the files of this run stay with their bucket");
        self.app
            .add_paths(vec![self.file("for-another-bucket.txt", 10)]);
        let waits = |name| {
            self.row(name)
                .detail
                .contains("starts with the next upload")
        };
        self.until("a file for another bucket waits", || {
            self.rows().len() == files.len() + 1 && waits("for-another-bucket.txt")
        })
        .await;
        assert_eq!(
            self.row("отчёт-за-год.docx").detail,
            "assets/builds/отчёт-за-год.docx"
        );
        assert_eq!(page.get_destination(), "missing-bucket/assets/builds/");
        self.app.show_error(
            "A long message has to be readable to its end, because it is often the only place that \
             says what happened and what to do about it.",
        );
        self.shot("upload-other-bucket").await;
        page.invoke_remove(self.row("for-another-bucket.txt").id);
        shell.invoke_select_bucket(0);
        self.until("the first bucket is shown again", || {
            self.rows().len() == files.len()
                && page.get_destination() == "test-bucket/assets/builds/"
        })
        .await;

        page.set_dragging(true);
        self.shot("upload-running-drag").await;
        page.set_dragging(false);

        page.invoke_pause_or_resume();
        self.until("the upload is paused", || {
            page.get_paused() && self.row("app-1.7.5-win-x64.zip").state == RowState::Paused
        })
        .await;
        self.shot("upload-paused").await;
        page.invoke_cancel_all();
        self.until("cancelling asks about the parts", || {
            self.dialog_is("Cancel the uploads?")
        })
        .await;
        self.shot("dialog-parts").await;
        self.answer(2, "", false);

        // A question that waits in a closed window is found again.
        self.app.exit();
        self.until("the exit asks about the parts", || {
            self.dialog_is("Cancel the uploads?")
        })
        .await;
        self.app.hide_window();
        self.app.exit();
        assert!(self.app.window().is_some());
        self.answer(2, "", false);

        // The queue goes on while the window is closed.
        self.app.hide_window();
        assert!(self.app.window().is_none());
        self.app.pause_or_resume();
        drop(window);
        pause(500).await;
        self.app.show_window();
        let window = self.window();
        let page = window.global::<Upload>();
        self.until("a reopened window shows the queue", || {
            self.rows().len() == files.len() && !page.get_paused()
        })
        .await;
        self.server.set_faults(Faults::default());
        self.until("the queue is done", || !page.get_running())
            .await;
        let done = self
            .rows()
            .iter()
            .filter(|row| row.state == RowState::Done)
            .count();
        assert_eq!(done, files.len() - 1);
        let kept = self.server.object("assets/builds/installer-banner (1).png");
        assert!(kept.is_some(), "{:?}", self.server.keys());

        page.invoke_show_error(self.row("release-notes.md").id);
        self.until("the error is explained", || {
            self.dialog_is("The upload failed")
        })
        .await;
        self.shot("dialog-error").await;
        self.answer(-1, "", false);
        page.invoke_retry_failed();
        self.until("the failed file is uploaded", || {
            !page.get_can_retry() && !page.get_running()
        })
        .await;
        self.shot("upload-done").await;
        page.invoke_clear_completed();
        self.until("the list is empty again", || page.get_count() == 0)
            .await;
        self.destination_of_a_retry().await;
        self.keyboard_and_sizes().await;
        self.stopping_for_an_exit().await;
    }

    /// Walks through the folders of the bucket to say where files go.
    async fn choosing_a_folder(&self) {
        let window = self.window();
        let page = window.global::<Upload>();
        let picker = window.global::<Folders>();
        let layers = window.global::<crate::Layers>();
        let names = || -> Vec<String> {
            let rows = picker.get_rows();
            rows.iter().map(|row| row.name.to_string()).collect()
        };
        let is_at = |prefix: &str| {
            let crumbs = picker.get_crumbs();
            !picker.get_loading() && crumbs.iter().last().unwrap().prefix == prefix
        };
        page.invoke_set_prefix("".into());
        page.invoke_choose_folder();
        self.until("the folders of the bucket are listed", || {
            is_at("") && names().contains(&"releases".to_owned())
        })
        .await;
        self.check_names("the choice of a folder");
        self.shot("upload-folders").await;

        // With the keyboard: down to the folder, into it, back out of it, and in again.
        let index = names().iter().position(|name| name == "releases").unwrap();
        for _ in 0..index {
            self.press(Key::DownArrow);
        }
        self.press(Key::Return);
        self.until("Enter opens a folder", || {
            is_at("releases/") && names().contains(&"1.7.5".to_owned())
        })
        .await;
        self.shot("upload-folders-inside").await;
        self.press(Key::Backspace);
        self.until("Backspace leaves it", || is_at("")).await;
        assert_eq!(picker.get_cursor(), index as i32, "it is still selected");
        self.press(Key::Escape);
        self.until("Escape closes the choice", || !layers.get_folders())
            .await;
        assert_eq!(page.get_destination(), "test-bucket/");

        page.invoke_choose_folder();
        self.until("it opens again", || is_at("")).await;
        picker.invoke_go_to("releases/1.7.5/".into());
        self.until("a folder in a folder is open", || is_at("releases/1.7.5/"))
            .await;
        picker.invoke_edited("a/b".into());
        assert!(!picker.get_name_error().is_empty());
        self.shot("upload-folders-error").await;
        picker.invoke_choose();
        assert!(layers.get_folders(), "a wrong name is not used");
        picker.invoke_edited("new one".into());
        assert_eq!(picker.get_target(), "test-bucket/releases/1.7.5/new one/");
        picker.invoke_choose();
        assert!(!layers.get_folders());
        assert_eq!(
            page.get_destination(),
            "test-bucket/releases/1.7.5/new one/"
        );

        // It opens where files go now, also if that folder does not exist yet.
        let denied = Fault::Error {
            status: 403,
            code: "AccessDenied".to_owned(),
        };
        self.server
            .set_rules([Rule::new("ListObjectsV2", denied).times(1)]);
        page.invoke_choose_folder();
        self.until("a failure is explained", || {
            !picker.get_problem().is_empty()
        })
        .await;
        self.shot("upload-folders-failed").await;
        picker.invoke_refresh();
        self.until("the next try works", || {
            is_at("releases/1.7.5/new one/") && picker.get_problem().is_empty()
        })
        .await;
        self.small_shot("upload-folders-small").await;
        picker.invoke_cancel();
        self.server.set_faults(Faults::default());
        page.invoke_set_prefix("".into());
    }

    /// "To:" names the bucket and the key a file really has.
    async fn destination_of_a_retry(&self) {
        let window = self.window();
        let page = window.global::<Upload>();
        let shell = window.global::<Shell>();
        let denied = Fault::Error {
            status: 403,
            code: "AccessDenied".to_owned(),
        };
        self.server
            .set_rules([Rule::new("PutObject", denied).times(1)]);
        page.invoke_set_prefix("first".into());
        // Everything that was never started follows the active bucket at once.
        shell.invoke_select_bucket(1);
        assert_eq!(page.get_destination(), "missing-bucket/first/");
        shell.invoke_select_bucket(0);
        assert_eq!(page.get_destination(), "test-bucket/first/");
        let paths = ["retry.txt", "other.txt"].map(|name| self.file(name, 10));
        self.app.add_paths(paths.to_vec());
        self.until("two new files are in the queue", || self.rows().len() == 2)
            .await;
        shell.invoke_select_bucket(1);
        assert_eq!(page.get_destination(), "missing-bucket/first/");
        for name in ["retry.txt", "other.txt"] {
            let item = self.app.upload.queue.item(self.row(name).id as u64);
            assert_eq!(item.unwrap().bucket, "missing-bucket");
        }
        page.invoke_remove(self.row("other.txt").id);
        self.until("\"To:\" names the only file", || {
            page.get_destination() == "missing-bucket/first/retry.txt"
        })
        .await;
        shell.invoke_select_bucket(0);
        assert_eq!(page.get_destination(), "test-bucket/first/retry.txt");
        page.invoke_upload_all();
        self.until("the only file failed", || {
            !page.get_running() && self.row("retry.txt").state == RowState::Failed
        })
        .await;
        page.invoke_set_prefix("second".into());
        shell.invoke_select_bucket(1);
        assert_eq!(page.get_destination(), "test-bucket/first/retry.txt");
        pause(300).await;
        assert_eq!(page.get_destination(), "test-bucket/first/retry.txt");
        page.invoke_retry(self.row("retry.txt").id);
        self.until("it was uploaded to its first place", || {
            self.row("retry.txt").state == RowState::Done && !page.get_running()
        })
        .await;
        assert_eq!(page.get_destination(), "test-bucket/first/retry.txt");
        assert!(self.server.object("first/retry.txt").is_some());
        page.invoke_clear_completed();
        self.until("\"To:\" is about new files again", || {
            page.get_destination() == "missing-bucket/second/"
        })
        .await;
        shell.invoke_select_bucket(0);
    }

    async fn keyboard_and_sizes(&self) {
        let window = self.window();
        let page = window.global::<Upload>();
        self.check_names("the empty Upload page");
        page.invoke_set_prefix("".into());
        self.server.put("one.txt", "older");
        let paths = ["one.txt", "two.txt"].map(|name| self.file(name, 50));
        self.app.add_paths(paths.to_vec());
        self.until("two files are in the queue", || self.rows().len() == 2)
            .await;
        self.check_names("the Upload page with files");

        // Bucket, Settings, three pages, Files, Folder, Choose folder, Edit.
        self.tab(9).await;
        self.shot("upload-keyboard").await;
        self.press(Key::Return);
        self.until("Enter opens the destination", || page.get_editing())
            .await;
        self.press(" ");
        self.until("Space closes it again", || !page.get_editing())
            .await;
        self.tab(1).await;
        self.press(Key::Return);
        self.until(
            "Enter on \"Upload all\" starts, and the question appears",
            || self.dialog_is("This object already exists"),
        )
        .await;
        // Tab stays inside the dialog: the close button, the box, four buttons, and around again.
        self.tab(8).await;
        self.press(Key::Escape);
        self.until("Escape cancels like the close button", || {
            !page.get_running() && self.row("one.txt").status == "Cancelled"
        })
        .await;
        assert_eq!(self.server.object("one.txt").unwrap().data, "older");
        assert!(page.get_can_retry(), "cancelled files can be tried again");
        page.invoke_retry_failed();
        self.until("the question appears again", || {
            self.dialog_is("This object already exists")
        })
        .await;
        self.answer(3, "", false);
        // The page itself is drawn a moment later.
        self.until("\"Cancel all uploads\" does that", || {
            let totals = self.app.upload.queue.totals();
            !self.app.upload.queue.is_running() && totals.queued == 0 && totals.cancelled > 0
        })
        .await;
        assert_eq!(self.server.object("one.txt").unwrap().data, "older");
        page.invoke_retry(self.row("one.txt").id);
        self.until("the question appears once more", || {
            self.dialog_is("This object already exists")
        })
        .await;
        self.press(Key::Return);
        self.until("Enter keeps both files", || {
            !page.get_running() && self.server.object("one (1).txt").is_some()
        })
        .await;
        assert_eq!(self.server.object("one.txt").unwrap().data, "older");

        let size = window.window().size();
        let scale = window.window().scale_factor();
        window
            .window()
            .set_size(slint::LogicalSize::new(900.0, 560.0));
        page.invoke_show_editor(true);
        self.shot("upload-smallest-window").await;
        // The same small window on a screen with 150%.
        window
            .window()
            .set_size(slint::PhysicalSize::new(1350, 840));
        let set_scale = |scale_factor: f32| {
            let size = window.window().size().to_logical(scale_factor);
            let event = WindowEvent::ScaleFactorChanged { scale_factor };
            window.window().dispatch_event(event);
            window
                .window()
                .dispatch_event(WindowEvent::Resized { size });
        };
        self.until("the window is larger", || {
            window.window().size().width == 1350
        })
        .await;
        pause(100).await;
        set_scale(1.5);
        self.shot("upload-scale-150").await;
        set_scale(scale);
        window.window().set_size(size);
        page.invoke_show_editor(false);
        page.invoke_clear_completed();
        for row in self.rows() {
            page.invoke_remove(row.id);
        }
        self.until("the list is empty", || page.get_count() == 0)
            .await;
    }

    /// Everything an exit does before the app ends.
    async fn stopping_for_an_exit(&self) {
        let window = self.window();
        let page = window.global::<Upload>();
        let slow = |rules| Faults {
            bytes_per_second: 3 << 20,
            rules,
        };
        let late = Fault::Delay {
            milliseconds: 6_000,
        };
        let abort_hangs = Rule::new("AbortMultipartUpload", late);
        // The answer, faults, whether the app may end, and how many uploads stay unfinished in the bucket.
        for (name, button, rules, ends, left) in [
            ("going back", 2, vec![], false, 1),
            ("keeping the parts", 0, vec![], true, 1),
            ("discarding the parts", 1, vec![], true, 0),
            ("a clean-up that hangs", 1, vec![abort_hangs], false, 1),
        ] {
            self.server.set_faults(slow(rules));
            let before = self.server.unfinished_uploads();
            let file = format!("{}.bin", name.replace(' ', "-"));
            self.app.add_paths(vec![self.file(&file, 60 << 20)]);
            self.until("the file is in the queue", || !self.rows().is_empty())
                .await;
            page.invoke_upload_all();
            self.until("parts are uploaded", || self.row(&file).fraction > 0.2)
                .await;
            let limit = Duration::from_secs(if ends { 45 } else { 2 });
            let normal = self.app.stop_timeout.replace(limit);
            assert_eq!(normal, Duration::from_secs(45));
            let result = Rc::new(Cell::new(None));
            let (app, sink) = (self.app.clone(), result.clone());
            self.app.spawn(async move {
                sink.set(Some(app.stop_uploads_for_exit().await));
            });
            self.until("the exit asks", || self.dialog_is("Cancel the uploads?"))
                .await;
            self.answer(button, "", false);
            if name.contains("hangs") {
                let title = "The app is still finishing an upload";
                self.until("the app says that it stays open", || self.dialog_is(title))
                    .await;
                self.answer(-1, "", false);
            }
            self.until(name, || result.get() == Some(ends)).await;
            assert_eq!(self.app.upload.queue.is_running(), !ends);
            assert_eq!(self.server.unfinished_uploads() - before, left, "{name}");
            self.app.stop_timeout.set(normal);
            if button == 2 {
                self.app.upload.queue.stop(false);
            }
            self.until("the queue has ended", || !page.get_running())
                .await;
            page.invoke_remove(self.row(&file).id);
            self.until("the list is empty", || page.get_count() == 0)
                .await;
        }
        self.server.set_faults(Faults::default());
    }
}
