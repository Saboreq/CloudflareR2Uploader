//! The Files page: the list of one folder. What can be done with its objects is in `actions`.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use uploader_core::{
    browser::{self, Item, Pages},
    format, object_key,
    settings::{SortColumn, SortDirection},
    text,
};
use uploader_platform::locale;
use uploader_r2::CancellationToken;

use crate::{
    Crumb, FileKind, FileRow, Files, MainWindow, Page,
    app::{App, guarded},
    upload,
};

mod actions;
mod jobs;
mod selection;

use selection::Selection;

/// The inspector follows the selection only when it rests, so that holding an arrow key asks for nothing.
const INSPECTOR_DELAY: Duration = Duration::from_millis(250);

const SORT_ORDERS: [(&str, SortColumn, SortDirection); 8] = [
    ("Name · A→Z", SortColumn::Name, SortDirection::Ascending),
    ("Name · Z→A", SortColumn::Name, SortDirection::Descending),
    ("Type · A→Z", SortColumn::Type, SortDirection::Ascending),
    ("Type · Z→A", SortColumn::Type, SortDirection::Descending),
    (
        "Size · small→large",
        SortColumn::Size,
        SortDirection::Ascending,
    ),
    (
        "Size · large→small",
        SortColumn::Size,
        SortDirection::Descending,
    ),
    (
        "Modified · newest",
        SortColumn::Modified,
        SortDirection::Descending,
    ),
    (
        "Modified · oldest",
        SortColumn::Modified,
        SortDirection::Ascending,
    ),
];

/// Shown instead of an empty list.
#[derive(Clone, Default)]
struct Notice {
    title: String,
    text: String,
    can_retry: bool,
    can_upload: bool,
}

#[derive(Default)]
pub struct State {
    /// The profile and address the list belongs to.
    place: RefCell<String>,
    prefix: RefCell<String>,
    pages: RefCell<Pages>,
    /// Folders for the Back button.
    visited: RefCell<Vec<String>>,
    /// The loaded page as R2 sent it.
    items: RefCell<Vec<Item>>,
    /// The same after filtering and sorting. Has the same order as `rows`.
    view: RefCell<Vec<Item>>,
    rows: Rc<VecModel<FileRow>>,
    selection: RefCell<Selection>,
    filter: RefCell<String>,
    is_grid: Cell<bool>,
    is_loaded: Cell<bool>,
    is_loading: Cell<bool>,
    /// Counts the lists shown, so that a new one starts at the top.
    listing: Cell<i32>,
    notice: RefCell<Notice>,
    request: RefCell<CancellationToken>,
    inspector_timer: Timer,
    jobs: jobs::State,
}

/// "1 object" or "3 objects".
pub fn amount(number: usize, one: &str) -> String {
    if number == 1 {
        format!("1 {one}")
    } else {
        format!("{number} {one}s")
    }
}

/// The way to `prefix`, starting with the bucket.
pub fn crumbs(prefix: &str, bucket: String) -> ModelRc<Crumb> {
    let mut crumbs = object_key::breadcrumbs(prefix);
    crumbs[0].0 = bucket;
    let crumbs = crumbs.into_iter().map(|(name, prefix)| Crumb {
        name: name.into(),
        prefix: prefix.into(),
    });
    ModelRc::from(Rc::new(crumbs.collect::<VecModel<_>>()))
}

pub fn file_kind(item: &Item) -> FileKind {
    if item.is_folder {
        return FileKind::Folder;
    }
    match text::extension(&item.name).to_lowercase().as_str() {
        ".jpg" | ".jpeg" | ".png" | ".gif" | ".webp" | ".bmp" | ".tif" | ".tiff" | ".svg"
        | ".ico" => FileKind::Image,
        ".mp4" | ".mov" | ".avi" | ".mkv" | ".webm" | ".m4v" | ".mpeg" | ".mpg" => FileKind::Video,
        ".mp3" | ".wav" | ".flac" | ".ogg" | ".m4a" | ".aac" | ".opus" => FileKind::Audio,
        ".zip" | ".7z" | ".rar" | ".gz" | ".tar" | ".tgz" | ".bz2" | ".xz" | ".zst" => {
            FileKind::Archive
        }
        ".exe" | ".msi" | ".appimage" | ".deb" | ".rpm" | ".apk" | ".bin" => FileKind::Binary,
        ".dmg" | ".iso" | ".img" => FileKind::Disk,
        ".sig" | ".asc" | ".pem" | ".pub" | ".cer" | ".crt" => FileKind::Signature,
        _ => FileKind::File,
    }
}

pub fn row(item: &Item, is_selected: bool) -> FileRow {
    let (stem, tail) = upload::shown_name(&item.name);
    FileRow {
        stem,
        tail,
        key: item.key.as_str().into(),
        kind: file_kind(item),
        r#type: item.type_name().into(),
        size: if item.is_folder {
            "—".into()
        } else {
            format::size(item.size).into()
        },
        modified: item
            .modified
            .map_or_else(|| "—".to_owned(), locale::date_time)
            .into(),
        selected: is_selected,
    }
}

/// "17 items", or how many of them the filter shows.
fn item_count(shown: usize, loaded: usize, has_filter: bool) -> String {
    if has_filter {
        format!("{shown} of {} on this page", amount(loaded, "item"))
    } else {
        amount(shown, "item")
    }
}

fn selection_text(selection: browser::Selection) -> String {
    match selection.files + selection.folders {
        0 => String::new(),
        // The size of folders is not known.
        count if selection.files == 0 => format!("{count} selected"),
        count => format!("{count} selected · {}", format::size(selection.size)),
    }
}

/// What a click on a column header sorts by. Another click turns the order around.
fn next_order(
    column: SortColumn,
    (current, direction): (SortColumn, SortDirection),
) -> SortDirection {
    match (column == current, direction, column) {
        (true, SortDirection::Ascending, _) => SortDirection::Descending,
        (true, SortDirection::Descending, _) => SortDirection::Ascending,
        // The largest and the newest are what people look for.
        (false, _, SortColumn::Size | SortColumn::Modified) => SortDirection::Descending,
        (false, ..) => SortDirection::Ascending,
    }
}

impl App {
    pub fn connect_files(self: &Rc<Self>, window: &MainWindow) {
        let page = window.global::<Files>();
        page.set_rows(ModelRc::from(self.files.rows.clone()));
        page.set_sort_orders(ModelRc::from(Rc::new(
            SORT_ORDERS
                .iter()
                .map(|(name, ..)| (*name).into())
                .collect::<VecModel<_>>(),
        )));
        page.set_filter(self.files.filter.borrow().as_str().into());
        // Windows aligns what follows a tab on the right side of the menu.
        page.set_menu_tab(if cfg!(windows) { "\t" } else { "   " }.into());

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
        on!(on_back, |app| app.go_back());
        on!(on_up, |app| app.go_up());
        on!(on_refresh, |app| app.reload_files(None));
        on!(on_go_to, |app, prefix| app.go_to(prefix.into(), None));
        on!(on_open, |app| app.open_selected());
        on!(on_next_page, |app| app.turn_page(Pages::move_next));
        on!(on_previous_page, |app| app.turn_page(Pages::move_previous));
        on!(on_set_filter, |app, text| app.set_filter(text.into()));
        on!(on_escape, |app| app.files_escape());
        on!(on_set_sort, |app, index| {
            if let Some((_, column, direction)) = SORT_ORDERS.get(index as usize) {
                app.sort_files(*column, *direction);
            }
        });
        on!(on_sort_column, |app, column| {
            let column = SortColumn::from_stored(column).unwrap_or_default();
            app.sort_files(column, next_order(column, app.settings().sort()));
        });
        on!(on_set_grid, |app, is_grid| {
            app.files.is_grid.set(is_grid);
            app.push_files();
        });
        on!(on_go_to_upload, |app| app.show_page(Page::Upload));
        on!(on_toggle_inspector, |app| app.toggle_inspector());

        on!(on_click, |app, row, ctrl, shift| app.change_selection(
            |selection| selection.click(row as usize, ctrl, shift)
        ));
        on!(on_menu_click, |app, row| app.change_selection(
            |selection| selection.click_for_menu(row as usize)
        ));
        on!(on_step, |app, by, ctrl, shift| app.change_selection(
            |selection| selection.step(by, ctrl, shift)
        ));
        on!(on_toggle, |app, row| app.change_selection(|selection| {
            selection.click(row as usize, true, false)
        }));
        on!(on_select_all, |app, all| app
            .change_selection(|selection| selection.set_all(all)));

        on!(on_new_folder, |app| app.new_folder());
        on!(on_rename, |app| app.rename_selected());
        on!(on_move_to, |app| app.move_selected());
        on!(on_delete, |app| app.delete_selected());
        on!(on_download, |app| app.download_selected());
        on!(on_download_over, |app| app.download_over());
        on!(on_copy_keys, |app| app.copy_keys());
        on!(on_copy_urls, |app| app.copy_public_urls());
        on!(on_open_url, |app| app.open_public_url());
        on!(on_temporary_link, |app| app.create_temporary_link());
        on!(on_cancel_job, |app| app.cancel_job());

        self.push_files_to(window);
        self.push_job(window);
        self.connect_inspector(window);
    }

    /// The page was opened.
    pub fn files_shown(self: &Rc<Self>) {
        if self.files.is_loaded.get() {
            self.show_in_inspector();
        } else if !self.files.is_loading.get() {
            self.load_files(None);
        }
    }

    /// Another bucket was chosen, or the settings of this one changed.
    pub fn files_connection_changed(self: &Rc<Self>) {
        let state = &self.files;
        state.is_loaded.set(false);
        if *state.place.borrow() != self.files_place() {
            state.prefix.take();
            state.visited.take();
            self.clear_filter();
        }
        state.pages.take();
        if self.page() == Page::Files {
            self.load_files(None);
        } else {
            // Nothing of the old bucket stays visible until the page opens.
            state.request.borrow().cancel();
            state.is_loading.set(false);
            state.items.take();
            self.show_items(|_| false);
        }
    }

    fn files_place(&self) -> String {
        let settings = self.settings();
        let profile = settings.active_profile();
        let address = profile.service_url().unwrap_or_default();
        format!("{}\n{address}\n{}", profile.id, profile.bucket_name.trim())
    }

    // Folders and pages

    /// Loads the first page of the current folder again. `select` is the key of the item to select.
    fn reload_files(self: &Rc<Self>, select: Option<String>) {
        self.files.pages.take();
        self.load_files(select);
    }

    fn load_files(self: &Rc<Self>, select: Option<String>) {
        let state = &self.files;
        let cancel = CancellationToken::new();
        state.request.replace(cancel.clone()).cancel();
        *state.place.borrow_mut() = self.files_place();
        let connection = match self.connection() {
            Ok(connection) => connection,
            Err(error) => {
                state.is_loading.set(false);
                self.show_notice(Notice {
                    title: "Connection is not configured".to_owned(),
                    text: error.explain().detail,
                    ..Notice::default()
                });
                return;
            }
        };
        self.change_selection(|selection| selection.set_all(false));
        state.is_loading.set(true);
        self.push_files();
        let prefix = state.prefix.borrow().clone();
        let token = state.pages.borrow().current_token().map(str::to_owned);
        let app = self.clone();
        self.spawn(async move {
            let running = cancel.clone();
            let result = app
                .run(async move { connection.list(&prefix, token.as_deref(), &running).await })
                .await;
            // Something else was opened in the meantime.
            if cancel.is_cancelled() {
                return;
            }
            let state = &app.files;
            state.is_loading.set(false);
            match result {
                Ok(page) => {
                    state.pages.borrow_mut().set_next(page.next);
                    *state.items.borrow_mut() = page.items;
                    state.is_loaded.set(true);
                    state.listing.set(state.listing.get().wrapping_add(1));
                    app.show_items(|item| Some(&item.key) == select.as_ref());
                }
                Err(error) => {
                    let explanation = error.explain();
                    app.log.warning("Files.List", &explanation.headline);
                    app.show_notice(Notice {
                        title: explanation.headline,
                        text: explanation.detail,
                        can_retry: true,
                        can_upload: false,
                    });
                }
            }
        });
    }

    fn show_notice(self: &Rc<Self>, notice: Notice) {
        let state = &self.files;
        state.is_loaded.set(false);
        state.items.take();
        self.show_items(|_| false);
        *state.notice.borrow_mut() = notice;
        self.push_files();
    }

    /// Opens a folder, and remembers the current one for the Back button.
    fn go_to(self: &Rc<Self>, prefix: String, select: Option<String>) {
        let current = self.files.prefix.borrow().clone();
        if prefix != current {
            self.files.visited.borrow_mut().push(current);
            self.open_folder(prefix, select);
        }
    }

    fn open_folder(self: &Rc<Self>, prefix: String, select: Option<String>) {
        *self.files.prefix.borrow_mut() = prefix;
        self.clear_filter();
        self.reload_files(select);
    }

    fn go_up(self: &Rc<Self>) {
        let current = self.files.prefix.borrow().clone();
        self.go_to(object_key::parent_prefix(&current), Some(current));
    }

    fn go_back(self: &Rc<Self>) {
        let last = self.files.visited.borrow_mut().pop();
        if let Some(prefix) = last {
            let current = self.files.prefix.borrow().clone();
            self.open_folder(prefix, Some(current));
        }
    }

    fn open_selected(self: &Rc<Self>) {
        if let [item] = &*self.selected_items()
            && item.is_folder
        {
            self.go_to(item.key.clone(), None);
        }
    }

    fn turn_page(self: &Rc<Self>, turn: impl FnOnce(&mut Pages) -> bool) {
        let state = &self.files;
        if !state.is_loading.get() && turn(&mut state.pages.borrow_mut()) {
            self.load_files(None);
        }
    }

    // Filter and order

    fn set_filter(self: &Rc<Self>, text: String) {
        *self.files.filter.borrow_mut() = text;
        self.show_items_again();
    }

    fn clear_filter(&self) {
        self.files.filter.take();
        if let Some(window) = self.window() {
            window.global::<Files>().set_filter(Default::default());
        }
    }

    fn files_escape(self: &Rc<Self>) {
        if self.files.filter.borrow().is_empty() {
            self.change_selection(|selection| selection.set_all(false));
        } else {
            self.clear_filter();
            self.show_items_again();
        }
    }

    fn sort_files(self: &Rc<Self>, column: SortColumn, direction: SortDirection) {
        self.change_settings(|settings| {
            settings.browser_sort_column = column.stored();
            settings.browser_sort_direction = direction.stored();
        });
        self.show_items_again();
    }

    /// Filters and sorts the loaded items again. What is selected stays selected.
    fn show_items_again(self: &Rc<Self>) {
        if !self.files.is_loaded.get() {
            self.push_files();
            return;
        }
        let selected = self.selected_items();
        let keys: std::collections::HashSet<&str> =
            selected.iter().map(|item| item.key.as_str()).collect();
        self.show_items(|item| keys.contains(item.key.as_str()));
    }

    fn show_items(self: &Rc<Self>, is_selected: impl Fn(&Item) -> bool) {
        let state = &self.files;
        let filter = state.filter.borrow().clone();
        let view = browser::view(
            &state.items.borrow(),
            &filter,
            self.settings().sort(),
            &locale::compare,
        );
        *state.selection.borrow_mut() =
            Selection::new(view.len(), |index| is_selected(&view[index]));
        let rows = view.iter().map(|item| row(item, is_selected(item)));
        state.rows.set_vec(rows.collect::<Vec<_>>());
        *state.notice.borrow_mut() = if !view.is_empty() {
            Notice::default()
        } else if !state.items.borrow().is_empty() {
            Notice {
                title: "No matching objects".to_owned(),
                text: "The filter only looks at this page. Clear or change it to see the objects \
                       again."
                    .to_owned(),
                ..Notice::default()
            }
        } else {
            let is_top = state.prefix.borrow().is_empty();
            Notice {
                title: if is_top {
                    "This bucket is empty"
                } else {
                    "This folder is empty"
                }
                .to_owned(),
                text: "There are no objects or folders here.".to_owned(),
                can_upload: true,
                ..Notice::default()
            }
        };
        *state.view.borrow_mut() = view;
        self.push_files();
        self.selection_changed();
    }

    // Selection

    /// The selected items, or nothing while another list is being loaded.
    pub fn selected_items(&self) -> Vec<Item> {
        if self.files.is_loading.get() {
            return Vec::new();
        }
        let view = self.files.view.borrow();
        let selection = self.files.selection.borrow();
        let items = selection.indices().filter_map(|index| view.get(index));
        items.cloned().collect()
    }

    fn change_selection(self: &Rc<Self>, change: impl FnOnce(&mut Selection)) {
        let state = &self.files;
        if state.is_loading.get() {
            return;
        }
        let before = state.selection.borrow().chosen().to_vec();
        change(&mut state.selection.borrow_mut());
        let after = state.selection.borrow().chosen().to_vec();
        // Only the rows that changed are drawn again.
        for (index, is_selected) in after.iter().enumerate() {
            if before[index] != *is_selected
                && let Some(mut row) = state.rows.row_data(index)
            {
                row.selected = *is_selected;
                state.rows.set_row_data(index, row);
            }
        }
        if let Some(window) = self.window() {
            self.push_selection(&window);
        }
        if before != after {
            self.selection_changed();
        }
    }

    fn selection_changed(self: &Rc<Self>) {
        let app = Rc::downgrade(self);
        let timer = &self.files.inspector_timer;
        timer.start(TimerMode::SingleShot, INSPECTOR_DELAY, move || {
            guarded(|| {
                if let Some(app) = app.upgrade() {
                    app.show_in_inspector();
                }
            })
        });
    }

    // Drawing

    fn push_files(&self) {
        if let Some(window) = self.window() {
            self.push_files_to(&window);
        }
    }

    fn push_files_to(&self, window: &MainWindow) {
        let state = &self.files;
        let page = window.global::<Files>();
        let settings = self.settings();
        let prefix = state.prefix.borrow();
        page.set_crumbs(crumbs(&prefix, settings.active_profile().display_name()));
        let pages = state.pages.borrow();
        page.set_can_go_back(!state.visited.borrow().is_empty());
        page.set_can_go_up(!prefix.is_empty());
        page.set_has_previous(pages.has_previous());
        page.set_has_next(pages.has_next());
        page.set_page(format!("Page {}", pages.index() + 1).into());
        page.set_loading(state.is_loading.get());
        page.set_listing(state.listing.get());
        page.set_grid(state.is_grid.get());

        let notice = state.notice.borrow();
        page.set_notice_title(notice.title.as_str().into());
        page.set_notice_text(notice.text.as_str().into());
        page.set_notice_retry(notice.can_retry);
        page.set_notice_upload(notice.can_upload);

        let (column, direction) = settings.sort();
        let order = |(_, c, d): &(_, _, _)| (*c, *d) == (column, direction);
        let order = SORT_ORDERS.iter().position(order);
        page.set_sort(order.map_or(-1, |index| index as i32));
        page.set_sorted_column(column.stored());
        page.set_sorted_down(direction == SortDirection::Descending);

        let items = state.items.borrow();
        let has_filter = !state.filter.borrow().trim().is_empty();
        let shown = browser::summarize(&*state.view.borrow());
        let loaded = browser::summarize(&*items);
        page.set_items(item_count(shown.files + shown.folders, items.len(), has_filter).into());
        page.set_breakdown(
            format!(
                "{} · {}",
                amount(shown.folders, "folder"),
                amount(shown.files, "object")
            )
            .into(),
        );
        page.set_listed_size(format::size(loaded.size).into());
        self.push_selection(window);
    }

    fn push_selection(&self, window: &MainWindow) {
        let page = window.global::<Files>();
        let state = &self.files;
        let selected = self.selected_items();
        let summary = browser::summarize(&selected);
        let count = selected.len();
        let has_public_url = !self
            .settings()
            .active_profile()
            .public_base_url
            .trim()
            .is_empty();
        page.set_cursor(state.selection.borrow().cursor() as i32);
        page.set_selected(count as i32);
        page.set_all_selected(count > 0 && count == state.view.borrow().len());
        page.set_selection(selection_text(summary).into());
        page.set_one_selected(count == 1);
        page.set_one_file_selected(count == 1 && summary.files == 1);
        page.set_can_copy_urls(has_public_url && summary.files > 0);
        page.set_can_open_url(has_public_url && count == 1 && summary.files == 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, size: u64) -> Item {
        Item {
            key: format!("a/{name}"),
            name: name.trim_end_matches('/').to_owned(),
            is_folder: name.ends_with('/'),
            size,
            ..Item::default()
        }
    }

    #[test]
    fn rows_describe_objects_and_folders() {
        let file = row(&item("photo-of-the-office.JPG", 2048), true);
        assert_eq!((file.stem + &file.tail).as_str(), "photo-of-the-office.JPG");
        assert_eq!(file.kind, FileKind::Image);
        assert_eq!(
            (file.size.as_str(), file.modified.as_str()),
            ("2.00 KB", "—")
        );
        assert!(file.selected);
        let folder = row(&item("photos.zip/", 0), false);
        assert_eq!((folder.kind, folder.size.as_str()), (FileKind::Folder, "—"));
    }

    #[test]
    fn the_filter_admits_that_it_sees_one_page() {
        assert_eq!(item_count(1, 1, false), "1 item");
        assert_eq!(item_count(3, 250, true), "3 of 250 items on this page");
    }

    #[test]
    fn folders_are_not_counted_as_empty() {
        let text = |items: &[Item]| selection_text(browser::summarize(items));
        assert_eq!(text(&[]), "");
        assert_eq!(text(&[item("f/", 0)]), "1 selected");
        assert_eq!(
            text(&[item("f/", 0), item("a", 1024)]),
            "2 selected · 1.00 KB"
        );
    }

    #[test]
    fn headers_turn_the_order_around() {
        use {SortColumn::*, SortDirection::*};
        assert_eq!(next_order(Name, (Name, Ascending)), Descending);
        assert_eq!(next_order(Name, (Size, Descending)), Ascending);
        assert_eq!(next_order(Size, (Name, Ascending)), Descending);
        assert_eq!(next_order(Size, (Size, Descending)), Ascending);
        // Every order a header can choose is in the list too.
        for column in [Name, Type, Size, Modified] {
            for direction in [Ascending, Descending] {
                let found = SORT_ORDERS
                    .iter()
                    .any(|(_, c, d)| (*c, *d) == (column, direction));
                assert!(found);
            }
        }
    }
}
