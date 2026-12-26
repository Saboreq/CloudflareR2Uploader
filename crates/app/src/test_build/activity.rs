//! The Activity page.

use super::*;
use crate::{Activity, ActivityRow};
use uploader_core::activity::{Action, Outcome, Record};

/// Entries of several days, with everything a row can show.
fn samples(app: &App) {
    let entry = |hours: i64, action, outcome, target: &str, size: Option<u64>, ms: Option<u64>| {
        let mut record = Record::new(action, outcome, target);
        let ago = Duration::from_secs(hours as u64 * 3600);
        record.time = uploader_core::time::from_system(std::time::SystemTime::now() - ago);
        record.bucket = "storage".to_owned();
        record.size = size;
        record.duration_ms = ms;
        record
    };
    let mut renamed = entry(
        1,
        Action::Rename,
        Outcome::Success,
        "assets/builds/notes.md",
        Some(9_300),
        Some(900),
    );
    renamed.secondary_target = "assets/builds/release-notes.md".to_owned();
    let mut denied = entry(
        26,
        Action::Upload,
        Outcome::Failed,
        "assets/builds/release-notes-with-a-rather-long-name-for-one-row.md",
        None,
        Some(2_800),
    );
    denied.error_code = "SlowDown".to_owned();
    denied.error_message = "R2 is limiting the number of requests. Wait a moment and try again. \
                            Fewer parallel parts in Settings make this less likely."
        .to_owned();
    let mut connection = entry(
        74,
        Action::Connection,
        Outcome::Failed,
        "storage",
        None,
        Some(1_100),
    );
    connection.error_code = "SignatureDoesNotMatch".to_owned();
    connection.error_message = "The Secret Access Key is incorrect".to_owned();
    use Action::*;
    use Outcome::*;
    for record in [
        entry(
            0,
            Upload,
            Success,
            "assets/builds/launcher-icon.png",
            Some(62_700),
            Some(400),
        ),
        entry(
            0,
            PublicLink,
            Copied,
            "assets/builds/launcher-icon.png",
            None,
            None,
        ),
        entry(
            1,
            Download,
            Success,
            "assets/builds/app-1.7.5-win-x64.zip",
            Some(148 << 20),
            Some(12_400),
        ),
        renamed,
        entry(
            25,
            TemporaryLink,
            Created,
            "assets/builds/preview-clip.mp4",
            None,
            None,
        ),
        denied,
        entry(
            26,
            Upload,
            Cancelled,
            "репорт/отчёт-за-год.docx",
            None,
            Some(3_100),
        ),
        entry(
            27,
            Delete,
            Success,
            "assets/builds/old-installer.exe",
            Some(42 << 20),
            Some(300),
        ),
        entry(
            27,
            NewFolder,
            Success,
            "assets/builds/symbols/",
            None,
            Some(200),
        ),
        entry(
            73,
            Upload,
            Success,
            "报告/最终版本.pdf",
            Some(134 << 20),
            Some(754_000),
        ),
        entry(
            74,
            Upload,
            Skipped,
            "assets/builds/app-1.7.4-win-x64.zip",
            None,
            None,
        ),
        connection,
        entry(
            24 * 20,
            Move,
            Success,
            "older/file.bin",
            Some(5 << 20),
            Some(1_000),
        ),
    ] {
        app.history.record(record, &app.log);
    }
}

impl SelfTest {
    fn activity_rows(&self) -> Vec<ActivityRow> {
        let window = self.window();
        let rows = window.global::<Activity>().get_rows();
        rows.iter().filter(|row| !row.is_day).collect()
    }

    pub async fn activity_page(&self) {
        // Entries of the other parts would make the numbers below wrong.
        self.app.history.clear().unwrap();
        self.app.load_activity();
        let window = self.window();
        let page = window.global::<Activity>();
        self.until("there is no history", || {
            !page.get_loading() && !page.get_has_history()
        })
        .await;
        self.shot("activity-none").await;

        samples(&self.app);
        self.app.load_activity();
        self.until("the last seven days are shown", || {
            self.activity_rows().len() == 12
        })
        .await;
        assert_eq!(page.get_errors(), 2);
        assert_eq!(page.get_events(), "12 events");
        self.shot("activity").await;
        self.check_names("Activity");
        self.tab(18).await;
        self.shot("activity-focus").await;

        let failed = self.activity_rows();
        let failed = failed.iter().find(|row| row.outcome == "Failed").unwrap();
        page.invoke_select(failed.id.clone());
        self.until("the details are shown", || {
            page.get_details().row_count() == 5
        })
        .await;
        self.shot("activity-details").await;
        self.small_shot("activity-small").await;
        page.invoke_copy_details();

        // The keyboard moves through the entries and closes the details.
        page.invoke_select(self.activity_rows()[0].id.clone());
        for _ in 0..30 {
            page.invoke_move(1);
        }
        self.until("the last entry is selected", || {
            page.get_selected() == self.activity_rows()[11].id
        })
        .await;
        page.invoke_select("".into());
        assert_eq!(page.get_selected_row(), -1);

        page.invoke_set_filter(4);
        self.until("only errors are shown", || self.activity_rows().len() == 2)
            .await;
        self.shot("activity-errors").await;
        page.invoke_set_filter(0);
        page.set_search("INSTALLER".into());
        page.invoke_search_edited("INSTALLER".into());
        self.until("the search finds one entry", || {
            self.activity_rows().len() == 1
        })
        .await;
        page.set_search("nothing like this".into());
        page.invoke_search_edited("nothing like this".into());
        self.until("the search finds nothing", || {
            self.activity_rows().is_empty()
        })
        .await;
        self.shot("activity-no-result").await;
        page.set_search("".into());
        page.invoke_search_edited("".into());
        page.invoke_set_range(3);
        self.until("all entries are shown", || self.activity_rows().len() == 13)
            .await;

        let file = self.app.paths.root().join("export.csv");
        self.app.write_activity(file.clone()).await;
        let csv = fs::read_to_string(&file).unwrap();
        assert!(csv.starts_with("\u{FEFF}Timestamp (UTC),"));
        assert_eq!(csv.trim_end().lines().count(), 14);

        // New entries appear at once, or are counted while another page is open.
        let record = || Record::new(Action::Delete, Outcome::Success, "live.txt");
        self.app.record(record());
        self.until("a new entry appears", || self.activity_rows().len() == 14)
            .await;
        assert_eq!(self.app.unread(), 0);
        self.app.show_page(Page::Upload);
        self.app.record(record());
        self.until("the tab counts an unread entry", || self.app.unread() == 1)
            .await;
        self.shot("activity-unread").await;
        self.app.show_page(Page::Activity);
        assert_eq!(self.app.unread(), 0);

        // The state of the page survives a closed window.
        self.app.hide_window();
        drop(window);
        self.app.show_window();
        let window = self.window();
        let page = window.global::<Activity>();
        self.until("a reopened window shows the entries", || {
            self.activity_rows().len() == 15 && page.get_range() == 3
        })
        .await;

        for number in 0..4_000 {
            let name = format!("many/file-{number:04}.bin");
            let record = Record::new(Action::Upload, Outcome::Success, name);
            self.app.history.record(record, &self.app.log);
        }
        let started = Instant::now();
        self.app.load_activity();
        self.until("thousands of entries are shown", || {
            self.activity_rows().len() == 4_015
        })
        .await;
        self.say(&format!("That took {} ms.", started.elapsed().as_millis()));

        page.invoke_clear();
        self.until("clearing asks first", || {
            self.dialog_is("Clear the activity history?")
        })
        .await;
        self.shot("activity-clear").await;
        self.answer(1, "", false);
        pause(200).await;
        assert!(self.app.paths.activity_file().exists());
        page.invoke_clear();
        self.until("clearing asks again", || {
            self.dialog_is("Clear the activity history?")
        })
        .await;
        self.answer(0, "", false);
        self.until("the history is empty", || {
            !page.get_has_history() && self.activity_rows().is_empty()
        })
        .await;
        assert!(!self.app.paths.activity_file().exists());
        page.invoke_set_range(1);
    }
}
