//! The Activity page.

use std::{
    cell::{Cell, RefCell},
    fs,
    rc::Rc,
    time::Duration,
};

use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use uploader_core::{
    activity::{self, Action, Category, Day, Outcome, Query, Record, Summary},
    format,
    logging::{self},
};
use uploader_platform::{clipboard, dialogs as native, locale};

use crate::{
    Activity, ActivityField, ActivityKind, ActivityRow, ActivityTone, ButtonKind, MainWindow, Page,
    app::{App, guarded},
    dialogs::Dialog,
};

/// How long the page waits for more letters, or for more entries, before it reads the history again.
const DELAY: Duration = Duration::from_millis(250);

/// The date ranges in days. The last one has no start.
const RANGES: [Option<u32>; 4] = [Some(1), Some(7), Some(30), None];

pub struct State {
    /// Positions in the lists of the page.
    filter: Cell<i32>,
    range: Cell<i32>,
    search: RefCell<String>,
    selected: RefCell<Option<Record>>,
    /// Only the result of the newest query is shown.
    query: Cell<u64>,
    timer: Timer,
}

impl Default for State {
    fn default() -> Self {
        Self {
            filter: Cell::new(0),
            range: Cell::new(1),
            search: Default::default(),
            selected: Default::default(),
            query: Default::default(),
            timer: Default::default(),
        }
    }
}

/// What a query found, ready to be shown.
struct Found {
    rows: Vec<ActivityRow>,
    summary: Summary,
    /// In the date range, whatever else is chosen.
    errors: usize,
    has_history: bool,
}

/// "1 event" or "3 events".
fn count(number: usize, one: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {one}{plural}")
}

fn action_name(action: Action) -> &'static str {
    match action {
        Action::Upload => "Upload",
        Action::Download => "Download",
        Action::Delete => "Delete",
        Action::Rename => "Rename",
        Action::Move => "Move",
        Action::Copy => "Copy",
        Action::NewFolder => "New folder",
        Action::PublicLink => "Public link",
        Action::TemporaryLink => "Temporary link",
        Action::Connection => "Connection",
        Action::Update => "Update",
    }
}

fn kind(action: Action) -> ActivityKind {
    match action {
        Action::Upload => ActivityKind::Upload,
        Action::Download => ActivityKind::Download,
        Action::Delete => ActivityKind::Delete,
        Action::Rename => ActivityKind::Rename,
        Action::Move => ActivityKind::Move,
        Action::Copy => ActivityKind::Copy,
        Action::NewFolder => ActivityKind::NewFolder,
        Action::PublicLink => ActivityKind::PublicLink,
        Action::TemporaryLink => ActivityKind::TemporaryLink,
        Action::Connection => ActivityKind::Connection,
        Action::Update => ActivityKind::Other,
    }
}

fn outcome(outcome: Outcome) -> (&'static str, ActivityTone) {
    match outcome {
        Outcome::Success => ("Success", ActivityTone::Good),
        Outcome::Failed => ("Failed", ActivityTone::Bad),
        Outcome::Cancelled => ("Cancelled", ActivityTone::Neutral),
        Outcome::Skipped => ("Skipped", ActivityTone::Neutral),
        Outcome::Copied => ("Copied", ActivityTone::Neutral),
        Outcome::Created => ("Created", ActivityTone::Neutral),
    }
}

/// "0.4s", or "12:34" from one minute on.
fn duration(milliseconds: u64, separator: &str) -> String {
    if milliseconds >= 60_000 {
        return format::duration(Duration::from_millis(milliseconds));
    }
    let tenths = (milliseconds + 50) / 100;
    format!("{}{separator}{}s", tenths / 10, tenths % 10)
}

/// The error code and message of a failed entry.
fn error_text(record: &Record) -> String {
    let parts = [&record.error_code, &record.error_message];
    let parts = parts.into_iter().filter(|text| !text.is_empty());
    parts.map(String::as_str).collect::<Vec<_>>().join(": ")
}

fn object_text(record: &Record) -> String {
    let error = error_text(record);
    if record.outcome == Outcome::Failed && !error.is_empty() {
        format!("{} — {error}", record.target)
    } else if record.secondary_target.is_empty() {
        record.target.clone()
    } else {
        format!("{} → {}", record.target, record.secondary_target)
    }
}

/// Everything but the time.
fn row(record: &Record, separator: &str) -> ActivityRow {
    let (outcome, tone) = outcome(record.outcome);
    let or_dash = |text: Option<String>| text.unwrap_or_else(|| "—".to_owned()).into();
    ActivityRow {
        is_day: false,
        id: record.id.as_str().into(),
        kind: kind(record.action),
        text: action_name(record.action).into(),
        object: object_text(record).into(),
        bucket: record.bucket.as_str().into(),
        size: or_dash(record.size.map(format::size)),
        duration: or_dash(record.duration_ms.map(|ms| duration(ms, separator))),
        time: Default::default(),
        outcome: outcome.into(),
        tone,
    }
}

fn day_name(day: &Day) -> String {
    let relative = match day.days_ago {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => locale::weekday(day.date),
    };
    format!("{relative} · {}", locale::long_date(day.date)).to_uppercase()
}

fn day_summary(day: &Day) -> String {
    let summary = activity::summarize(day.records.iter().map(|(_, record)| record));
    let mut text = count(summary.events, "event");
    if summary.transferred > 0 {
        text += &format!(" · {} transferred", format::size(summary.transferred));
    }
    if summary.failed > 0 {
        text += &format!(" · {}", count(summary.failed, "error"));
    }
    text
}

/// The entries, with a row in front of each day.
fn rows(records: Vec<Record>, separator: &str) -> Vec<ActivityRow> {
    let mut rows = Vec::new();
    for day in activity::by_day(records) {
        rows.push(ActivityRow {
            is_day: true,
            text: day_name(&day).into(),
            object: day_summary(&day).into(),
            ..Default::default()
        });
        rows.extend(day.records.iter().map(|(time, record)| ActivityRow {
            time: time.format("%H:%M:%S").to_string().into(),
            ..row(record, separator)
        }));
    }
    rows
}

/// The entry `step` rows away. Days are stepped over, and the ends are where it stops.
fn neighbour(is_day: &[bool], current: Option<usize>, step: i32) -> Option<usize> {
    let Some(current) = current else {
        return is_day.iter().position(|is_day| !is_day);
    };
    let entries: Vec<usize> = (0..is_day.len()).filter(|&index| !is_day[index]).collect();
    let position = entries.iter().position(|&index| index == current)?;
    let position = position.saturating_add_signed(step as isize);
    entries.get(position.min(entries.len() - 1)).copied()
}

fn details(record: &Record, separator: &str) -> Vec<ActivityField> {
    let mut fields = Vec::new();
    let mut add = |label: &str, text: String, mono, is_error| {
        if !text.is_empty() {
            fields.push(ActivityField {
                label: label.into(),
                text: text.into(),
                mono,
                is_error,
            });
        }
    };
    add("Object", record.target.clone(), true, false);
    add("Destination", record.secondary_target.clone(), true, false);
    add("Error", error_text(record), false, true);
    add("Bucket", record.bucket.clone(), false, false);
    add("Time", locale::date_time(record.time), false, false);
    let size = record.size.map(|size| {
        if size < 1024 {
            format::size(size)
        } else {
            format!("{} ({size} bytes)", format::size(size))
        }
    });
    let duration = record.duration_ms.map(|ms| duration(ms, separator));
    add("Size", size.unwrap_or_default(), false, false);
    add("Duration", duration.unwrap_or_default(), false, false);
    add("Reference", record.correlation_id.clone(), true, false);
    fields
}

fn details_title(record: &Record) -> String {
    let (outcome, _) = outcome(record.outcome);
    format!("{} · {outcome}", action_name(record.action))
}

fn query(filter: i32, range: i32, search: &str) -> Query {
    let days = usize::try_from(range).ok().and_then(|i| RANGES.get(i));
    Query {
        category: match filter {
            1 => Some(Category::Uploads),
            2 => Some(Category::Downloads),
            3 => Some(Category::Changes),
            _ => None,
        },
        errors_only: filter == 4,
        from: days.copied().flatten().map(activity::start_of_days),
        search: search.to_owned(),
        ..Query::default()
    }
}

/// Splits what is in the date range into what is shown and the number of errors.
fn filter(mut in_range: Vec<Record>, query: &Query) -> (Vec<Record>, usize) {
    let errors = activity::summarize(&in_range).failed;
    in_range.retain(|record| query.matches(record));
    (in_range, errors)
}

impl App {
    pub fn connect_activity(self: &Rc<Self>, window: &MainWindow) {
        let page = window.global::<Activity>();
        macro_rules! on {
            ($setter:ident, |$app:ident $(, $argument:ident)*| $body:expr) => {
                let weak = Rc::downgrade(self);
                page.$setter(move |$($argument),*| {
                    if let Some($app) = weak.upgrade() {
                        guarded(|| {
                            $body;
                        });
                    }
                });
            };
        }
        on!(on_set_filter, |app, index| {
            app.activity.filter.set(index);
            app.load_activity();
        });
        on!(on_set_range, |app, index| {
            app.activity.range.set(index);
            app.load_activity();
        });
        on!(on_search_edited, |app, text| {
            *app.activity.search.borrow_mut() = text.into();
            app.load_activity_later();
        });
        on!(on_select, |app, id| app.select_activity(id.to_string()));
        on!(on_move, |app, step| app.move_in_activity(step));
        on!(on_copy_details, |app| app.copy_activity_details());
        on!(on_export, |app| app.export_activity());
        on!(on_clear, |app| app.clear_activity());

        page.set_loading(true);
        page.set_search(self.activity.search.borrow().as_str().into());
        self.push_activity_choices(window);
        self.push_activity_details(window);
    }

    fn push_activity_choices(&self, window: &MainWindow) {
        let page = window.global::<Activity>();
        page.set_filter(self.activity.filter.get());
        page.set_range(self.activity.range.get());
        let days = self.settings().activity_retention_days.max(0) as usize;
        page.set_retention(format!("History kept for {}", count(days, "day")).into());
    }

    fn push_activity_details(&self, window: &MainWindow) {
        let page = window.global::<Activity>();
        let selected = self.activity.selected.borrow();
        let id = selected.as_ref().map_or("", |record| &record.id);
        let row = page
            .get_rows()
            .iter()
            .position(|row| !row.is_day && row.id == id);
        page.set_selected_row(row.map_or(-1, |row| row as i32));
        page.set_selected(id.into());
        if let Some(record) = &*selected {
            let fields = details(record, &locale::decimal_separator());
            page.set_details_title(details_title(record).into());
            page.set_details(ModelRc::from(Rc::new(VecModel::from(fields))));
        }
    }

    /// The page was opened.
    pub fn activity_shown(self: &Rc<Self>) {
        self.set_unread(0);
        self.load_activity();
    }

    /// An entry was added to the history.
    pub fn activity_recorded(self: &Rc<Self>, _record: &Record) {
        if self.page() == Page::Activity && self.window().is_some() {
            self.load_activity_later();
        } else {
            self.set_unread(self.unread() + 1);
        }
    }

    /// Many requests in a short time lead to one query. The first one decides when, so that a steady
    /// stream of entries cannot hold it up.
    fn load_activity_later(self: &Rc<Self>) {
        let timer = &self.activity.timer;
        if timer.running() {
            return;
        }
        let app = Rc::downgrade(self);
        timer.start(TimerMode::SingleShot, DELAY, move || {
            guarded(|| {
                if let Some(app) = app.upgrade() {
                    app.load_activity();
                }
            })
        });
    }

    /// Removes entries that are older than the settings allow now.
    pub fn activity_retention_changed(self: &Rc<Self>) {
        let days = self.settings().activity_retention_days.max(1) as u32;
        let app = self.clone();
        self.spawn(async move {
            let history = app.history.clone();
            if let Err(error) = app.run_blocking(move || history.prune(days)).await {
                app.log.warning("Activity.Prune", &error.to_string());
            }
            if app.page() == Page::Activity {
                app.load_activity();
            }
        });
    }

    fn activity_query(&self) -> Query {
        let state = &self.activity;
        query(
            state.filter.get(),
            state.range.get(),
            &state.search.borrow(),
        )
    }

    /// Reads the history again and shows it.
    pub fn load_activity(self: &Rc<Self>) {
        self.activity.timer.stop();
        let Some(window) = self.window() else {
            return;
        };
        self.push_activity_choices(&window);
        let number = self.activity.query.get() + 1;
        self.activity.query.set(number);
        let (query, history) = (self.activity_query(), self.history.clone());
        let app = self.clone();
        self.spawn(async move {
            let result = app
                .run_blocking(move || {
                    let all = history.query(&Query::default())?;
                    let has_history = !all.is_empty();
                    let start = query.from;
                    let in_range = all
                        .into_iter()
                        .filter(|record| start.is_none_or(|start| record.time >= start))
                        .collect();
                    let (records, errors) = filter(in_range, &query);
                    std::io::Result::Ok(Found {
                        summary: activity::summarize(&records),
                        rows: rows(records, &locale::decimal_separator()),
                        errors,
                        has_history,
                    })
                })
                .await;
            if app.activity.query.get() != number {
                return;
            }
            let Some(window) = app.window() else {
                return;
            };
            match result {
                Ok(found) => app.show_activity(&window, found),
                Err(error) => {
                    let text = logging::sanitize(&error.to_string());
                    app.log.warning("Activity.Load", &text);
                    let page = window.global::<Activity>();
                    page.set_loading(false);
                    page.set_rows(ModelRc::default());
                    page.set_problem(text.into());
                }
            }
        });
    }

    fn show_activity(&self, window: &MainWindow, found: Found) {
        let page = window.global::<Activity>();
        page.set_loading(false);
        page.set_problem(Default::default());
        page.set_rows(ModelRc::from(Rc::new(VecModel::from(found.rows))));
        page.set_errors(found.errors as i32);
        page.set_has_history(found.has_history);
        let summary = found.summary;
        page.set_events(count(summary.events, "event").into());
        page.set_succeeded(format!("{} succeeded", summary.succeeded).into());
        page.set_failed(if summary.failed > 0 {
            format!("{} failed", summary.failed).into()
        } else {
            Default::default()
        });
        page.set_transferred(
            format!("{} transferred in range", format::size(summary.transferred)).into(),
        );
        self.push_activity_details(window);
        if page.get_selected_row() < 0 {
            // The details would describe something that is not in the list.
            self.activity.selected.take();
            self.push_activity_details(window);
        }
    }

    /// Shows the details of an entry, or closes them if there is no such entry.
    fn select_activity(self: &Rc<Self>, id: String) {
        let Some(window) = self.window() else {
            return;
        };
        let page = window.global::<Activity>();
        let row = page
            .get_rows()
            .iter()
            .position(|row| !row.is_day && row.id == id.as_str());
        page.set_selected_row(row.map_or(-1, |row| row as i32));
        if row.is_none() {
            self.activity.selected.take();
            self.push_activity_details(&window);
            return;
        }
        page.set_selected(id.as_str().into());
        let history = self.history.clone();
        let app = self.clone();
        self.spawn(async move {
            let wanted = id.clone();
            let record = app
                .run_blocking(move || {
                    let records = history.query(&Query::default()).unwrap_or_default();
                    records.into_iter().find(|record| record.id == wanted)
                })
                .await;
            let Some(window) = app.window() else {
                return;
            };
            // Another entry may have been chosen since.
            if window.global::<Activity>().get_selected() == id.as_str() {
                *app.activity.selected.borrow_mut() = record;
                app.push_activity_details(&window);
            }
        });
    }

    fn move_in_activity(self: &Rc<Self>, step: i32) {
        let Some(window) = self.window() else {
            return;
        };
        let page = window.global::<Activity>();
        let rows = page.get_rows();
        let is_day: Vec<bool> = rows.iter().map(|row| row.is_day).collect();
        let current = usize::try_from(page.get_selected_row()).ok();
        if let Some(row) = neighbour(&is_day, current, step).and_then(|index| rows.row_data(index))
        {
            self.select_activity(row.id.to_string());
        }
    }

    fn copy_activity_details(self: &Rc<Self>) {
        let text = {
            let selected = self.activity.selected.borrow();
            let Some(record) = &*selected else {
                return;
            };
            let mut lines = vec![details_title(record)];
            for field in details(record, &locale::decimal_separator()) {
                lines.push(format!("{}: {}", field.label, field.text));
            }
            lines.join("\r\n")
        };
        if clipboard::set_text(&text) {
            self.show_success("Details copied");
        } else {
            self.show_error("The clipboard is in use by another program");
        }
    }

    fn export_activity(self: &Rc<Self>) {
        let app = self.clone();
        let owner = self.window_handle();
        self.spawn(async move {
            let path = app
                .run_blocking(move || {
                    let today = locale::file_date();
                    let name = format!("cloudflare-r2-activity-{today}.csv");
                    native::save_file(owner, "Export activity history", &name)
                })
                .await;
            if let Some(path) = path {
                app.write_activity(path).await;
            }
        });
    }

    /// Writes the entries of the current view as a table.
    pub async fn write_activity(self: &Rc<Self>, path: std::path::PathBuf) {
        let (query, history) = (self.activity_query(), self.history.clone());
        let result = self
            .run_blocking(move || {
                let records = history.query(&query)?;
                // The mark at the start tells spreadsheet programs that this is UTF-8.
                fs::write(path, format!("\u{FEFF}{}", activity::to_csv(&records)))?;
                std::io::Result::Ok(records.len())
            })
            .await;
        match result {
            Ok(number) => self.show_success(format!("{} exported", count(number, "event"))),
            Err(error) => {
                let text = logging::sanitize(&error.to_string());
                self.log.warning("Activity.Export", &text);
                self.ask(Dialog::message("The export could not be written", text))
                    .await;
            }
        }
    }

    fn clear_activity(self: &Rc<Self>) {
        let app = self.clone();
        self.spawn(async move {
            let question = Dialog::new(
                "Clear the activity history?",
                "This permanently removes every recorded event from this computer. It does not change \
                 anything in the bucket.",
            )
            .buttons(&[
                ("Clear history", ButtonKind::DangerFilled),
                ("Cancel", ButtonKind::Normal),
            ]);
            if app.ask(question).await.is_none_or(|reply| reply.button != 0) {
                return;
            }
            let history = app.history.clone();
            let result = app.run_blocking(move || history.clear()).await;
            app.load_activity();
            if let Err(error) = result {
                app.log.warning("Activity.Clear", &error.to_string());
                app.ask(Dialog::message(
                    "Activity history could not be cleared",
                    "The history file is still present. Close programs using it and try again.",
                ))
                .await;
            } else {
                app.set_unread(0);
                app.show_success("Activity history cleared");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uploader_core::time;

    fn record(action: Action, outcome: Outcome, target: &str, time: &str) -> Record {
        let mut record = Record::new(action, outcome, target);
        record.time = time::parse_utc(time).unwrap();
        record
    }

    #[test]
    fn objects_show_where_they_went_or_what_went_wrong() {
        let mut renamed = record(
            Action::Rename,
            Outcome::Success,
            "a.md",
            "2026-08-04T12:00:00Z",
        );
        renamed.secondary_target = "b.md".to_owned();
        assert_eq!(object_text(&renamed), "a.md → b.md");
        renamed.outcome = Outcome::Failed;
        assert_eq!(object_text(&renamed), "a.md → b.md");
        renamed.error_code = "SlowDown".to_owned();
        assert_eq!(object_text(&renamed), "a.md — SlowDown");
        renamed.error_message = "Try again.".to_owned();
        assert_eq!(object_text(&renamed), "a.md — SlowDown: Try again.");
        let fields = details(&renamed, ".");
        let labels: Vec<_> = fields.iter().map(|field| field.label.as_str()).collect();
        assert_eq!(labels, ["Object", "Destination", "Error", "Time"]);
    }

    #[test]
    fn durations_are_short() {
        assert_eq!(duration(0, "."), "0.0s");
        assert_eq!(duration(449, "."), "0.4s");
        assert_eq!(duration(12_450, ","), "12,5s");
        assert_eq!(duration(754_300, "."), "12:34");
    }

    #[test]
    fn every_day_starts_with_its_own_row() {
        let mut upload = record(
            Action::Upload,
            Outcome::Success,
            "a",
            "2020-08-04T12:00:00Z",
        );
        upload.size = Some(2048);
        let records = [
            upload,
            record(Action::Delete, Outcome::Failed, "b", "2020-08-04T12:00:00Z"),
            record(Action::Copy, Outcome::Success, "c", "2020-08-01T12:00:00Z"),
        ];
        let rows = rows(records.to_vec(), ".");
        let is_day: Vec<bool> = rows.iter().map(|row| row.is_day).collect();
        assert_eq!(is_day, [true, false, false, true, false]);
        let summary = "2 events · 2.00 KB transferred · 1 error";
        assert_eq!(rows[0].object, summary);
        assert!(rows[0].text.contains("2020"), "{}", rows[0].text);
        assert_eq!(rows[1].size, "2.00 KB");
        assert_eq!(rows[2].tone, ActivityTone::Bad);
        assert_eq!(rows[3].object, "1 event");
    }

    #[test]
    fn the_arrow_keys_step_over_days() {
        let is_day = [true, false, false, true, false];
        assert_eq!(neighbour(&is_day, None, 1), Some(1));
        assert_eq!(neighbour(&is_day, Some(2), 1), Some(4));
        assert_eq!(neighbour(&is_day, Some(4), 1), Some(4));
        assert_eq!(neighbour(&is_day, Some(4), -1), Some(2));
        assert_eq!(neighbour(&is_day, Some(1), -1), Some(1));
        assert_eq!(neighbour(&[], None, 1), None);
    }

    #[test]
    fn the_number_of_errors_ignores_the_filter() {
        let records = vec![
            record(Action::Delete, Outcome::Failed, "a", "2026-08-04T12:00:00Z"),
            record(
                Action::Upload,
                Outcome::Success,
                "b",
                "2026-08-04T12:00:00Z",
            ),
        ];
        let (shown, errors) = filter(records, &query(1, 3, ""));
        assert_eq!((shown.len(), errors), (1, 1));
        assert_eq!(shown[0].target, "b");
        assert!(query(0, 0, "").from > query(0, 1, "").from);
        assert_eq!(query(0, 3, "").from, None);
        assert!(query(4, 3, "").errors_only);
    }
}
