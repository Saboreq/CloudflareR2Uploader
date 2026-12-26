//! The Upload page, and dialogs in general.

use super::*;
use crate::{RowState, Upload, UploadRow};

impl SelfTest {
    fn rows(&self) -> Vec<UploadRow> {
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
    }
}
