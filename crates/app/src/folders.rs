//! Choosing where uploads go by walking through the folders of the bucket.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use uploader_core::{
    browser::{self, Item},
    object_key,
    settings::{SortColumn, SortDirection},
};
use uploader_platform::locale;
use uploader_r2::CancellationToken;

use crate::{
    FolderRow, Folders, Layers, MainWindow,
    app::{App, guarded},
    files,
};

/// A folder can hold any number of files, and R2 sends them together with the folders. After this many
/// answers of up to 1000 entries the search ends.
const MOST_REQUESTS: usize = 20;

#[derive(Default)]
pub struct State {
    prefix: RefCell<String>,
    new_folder: RefCell<String>,
    folders: RefCell<Vec<Item>>,
    rows: Rc<VecModel<FolderRow>>,
    files: Cell<usize>,
    /// Folders that exist, but that no upload can go to.
    unusable: Cell<usize>,
    is_cut_short: Cell<bool>,
    is_loading: Cell<bool>,
    /// What went wrong, and what to do about it.
    problem: RefCell<(String, String)>,
    /// Counts the folders opened, so that each starts at the top.
    listing: Cell<i32>,
    request: RefCell<CancellationToken>,
}

/// The folder an upload to `prefix` really goes to.
fn real_folder(prefix: &str) -> String {
    object_key::normalize_prefix(&object_key::normalize(prefix))
}

/// The folder to use: the open one, or a new one inside it.
fn chosen(open: &str, new_folder: &str) -> Result<String, &'static str> {
    let name = new_folder.trim();
    if name.is_empty() {
        return Ok(open.to_owned());
    }
    object_key::validate_leaf_name(name)?;
    Ok(object_key::child_of(open, name, true))
}

fn summary(folders: usize, files: usize, unusable: usize, is_cut_short: bool) -> String {
    let mut text = format!(
        "{} · {}",
        files::amount(folders, "folder"),
        files::amount(files, "file")
    );
    if unusable > 0 {
        text += &format!(
            " · not shown: {} with a name that uploads cannot use",
            files::amount(unusable, "folder")
        );
    }
    if is_cut_short {
        text +=
            ". There is more in here than was read; a missing folder can be typed with \"Edit\".";
    }
    text
}

impl App {
    pub fn connect_folders(self: &Rc<Self>, window: &MainWindow) {
        let picker = window.global::<Folders>();
        picker.set_rows(ModelRc::from(self.folders.rows.clone()));

        macro_rules! on {
            ($setter:ident, |$app:ident $(, $argument:ident)*| $body:expr) => {
                let weak = Rc::downgrade(self);
                picker.$setter(move |$($argument),*| {
                    if let Some($app) = weak.upgrade() {
                        guarded(|| {
                            $body;
                        });
                    }
                });
            };
        }
        on!(on_go_to, |app, prefix| app
            .list_folders(prefix.into(), None));
        on!(on_up, |app| {
            let current = app.folders.prefix.borrow().clone();
            if !current.is_empty() {
                app.list_folders(object_key::parent_prefix(&current), Some(current));
            }
        });
        on!(on_refresh, |app| {
            let current = app.folders.prefix.borrow().clone();
            app.list_folders(current, None);
        });
        on!(on_edited, |app, text| {
            *app.folders.new_folder.borrow_mut() = text.into();
            app.push_folders();
        });
        on!(on_choose, |app| app.use_folder());
        on!(on_cancel, |app| app.close_folders());
    }

    /// Opens at the folder that files go to now.
    pub fn show_folders(self: &Rc<Self>) {
        if let Some(window) = self.window() {
            window.global::<Layers>().set_folders(true);
            self.list_folders(real_folder(&self.destination_prefix()), None);
        }
    }

    pub fn are_folders_open(&self) -> bool {
        self.window()
            .is_some_and(|window| window.global::<Layers>().get_folders())
    }

    pub fn close_folders(&self) {
        let state = &self.folders;
        state.request.borrow().cancel();
        state.is_loading.set(false);
        state.folders.take();
        state.rows.set_vec(Vec::new());
        if let Some(window) = self.window() {
            window.global::<Layers>().set_folders(false);
        }
    }

    fn use_folder(&self) {
        let state = &self.folders;
        let folder = chosen(&state.prefix.borrow(), &state.new_folder.borrow());
        // The button is off if the name cannot be used, but there may be other ways to press it.
        if let Ok(folder) = folder {
            self.close_folders();
            self.set_destination_prefix(folder);
        }
    }

    /// Reads the folders inside `prefix`. `from` is the one the keyboard should be at.
    fn list_folders(self: &Rc<Self>, prefix: String, from: Option<String>) {
        let state = &self.folders;
        let cancel = CancellationToken::new();
        state.request.replace(cancel.clone()).cancel();
        *state.prefix.borrow_mut() = prefix.clone();
        state.new_folder.take();
        state.folders.take();
        state.rows.set_vec(Vec::new());
        state.files.set(0);
        state.unusable.set(0);
        state.is_cut_short.set(false);
        state.problem.take();
        state.listing.set(state.listing.get().wrapping_add(1));
        let connection = self.connection();
        state.is_loading.set(connection.is_ok());
        if let Some(window) = self.window() {
            let picker = window.global::<Folders>();
            picker.set_new_folder(Default::default());
            picker.set_cursor(0);
        }
        let connection = match connection {
            Ok(connection) => connection,
            Err(error) => {
                *state.problem.borrow_mut() = (
                    "Connection is not configured".to_owned(),
                    error.explain().detail,
                );
                self.push_folders();
                return;
            }
        };
        self.push_folders();
        let app = self.clone();
        self.spawn(async move {
            let state = &app.folders;
            let mut token = None;
            for _ in 0..MOST_REQUESTS {
                let (connection, prefix) = (connection.clone(), prefix.clone());
                let running = cancel.clone();
                let result = app
                    .run(async move {
                        connection
                            .list_many(&prefix, token.as_deref(), &running)
                            .await
                    })
                    .await;
                // Another folder was opened in the meantime, or the window was closed.
                if cancel.is_cancelled() {
                    return;
                }
                match result {
                    Ok(page) => {
                        token = page.next;
                        app.add_folders(page.items, from.as_deref());
                    }
                    Err(error) => {
                        let explanation = error.explain();
                        app.log.warning("Folders.List", &explanation.headline);
                        // An incomplete list would look like a complete one.
                        state.folders.take();
                        state.rows.set_vec(Vec::new());
                        *state.problem.borrow_mut() = (explanation.headline, explanation.detail);
                        token = None;
                    }
                }
                if token.is_none() {
                    break;
                }
                app.push_folders();
            }
            state.is_cut_short.set(token.is_some());
            state.is_loading.set(false);
            app.push_folders();
        });
    }

    fn add_folders(&self, items: Vec<Item>, from: Option<&str>) {
        let state = &self.folders;
        let (folders, files): (Vec<_>, Vec<_>) = items.into_iter().partition(|item| item.is_folder);
        state.files.set(state.files.get() + files.len());
        let count = folders.len();
        let usable: Vec<_> = folders
            .into_iter()
            .filter(|folder| real_folder(&folder.key) == folder.key)
            .collect();
        state
            .unusable
            .set(state.unusable.get() + count - usable.len());

        let Some(window) = self.window() else {
            return;
        };
        let picker = window.global::<Folders>();
        // The keyboard stays at its folder while more of them arrive.
        let cursor = usize::try_from(picker.get_cursor()).unwrap_or_default();
        let at_cursor = state.rows.row_data(cursor).map(|row| row.prefix);
        let is_new = |key: &&str| usable.iter().any(|folder| folder.key == *key);
        let stay_at = from
            .filter(is_new)
            .map(str::to_owned)
            .or(at_cursor.map(Into::into));

        let mut folders = state.folders.borrow_mut();
        folders.extend(usable);
        let order = (SortColumn::Name, SortDirection::Ascending);
        *folders = browser::view(&folders, "", order, &locale::compare);
        let rows = folders.iter().map(|folder| FolderRow {
            name: folder.name.as_str().into(),
            prefix: folder.key.as_str().into(),
        });
        state.rows.set_vec(rows.collect::<Vec<_>>());
        let cursor = folders
            .iter()
            .position(|folder| Some(&folder.key) == stay_at.as_ref());
        picker.set_cursor(cursor.unwrap_or_default() as i32);
    }

    fn push_folders(&self) {
        let Some(window) = self.window() else {
            return;
        };
        let state = &self.folders;
        let picker = window.global::<Folders>();
        let settings = self.settings();
        let profile = settings.active_profile();
        let prefix = state.prefix.borrow();
        picker.set_crumbs(files::crumbs(&prefix, profile.display_name()));
        picker.set_loading(state.is_loading.get());
        picker.set_listing(state.listing.get());
        let problem = state.problem.borrow();
        picker.set_problem(problem.0.as_str().into());
        picker.set_problem_text(problem.1.as_str().into());
        let summary = if problem.0.is_empty() {
            summary(
                state.folders.borrow().len(),
                state.files.get(),
                state.unusable.get(),
                state.is_cut_short.get(),
            )
        } else {
            String::new()
        };
        picker.set_summary(summary.into());
        let folder = chosen(&prefix, &state.new_folder.borrow());
        picker.set_name_error(folder.as_ref().err().copied().unwrap_or_default().into());
        let folder = folder.unwrap_or_else(|_| prefix.clone());
        picker.set_target(format!("{}/{folder}", profile.bucket_name).into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_folder_is_made_inside_the_open_one() {
        assert_eq!(chosen("a/b/", ""), Ok("a/b/".to_owned()));
        assert_eq!(chosen("a/b/", "  "), Ok("a/b/".to_owned()));
        assert_eq!(chosen("a/b/", " new one "), Ok("a/b/new one/".to_owned()));
        assert_eq!(chosen("", "new"), Ok("new/".to_owned()));
        for name in ["a/b", r"a\b", "..", "."] {
            assert!(chosen("a/", name).is_err(), "{name}");
        }
    }

    #[test]
    fn only_folders_that_uploads_reach_are_offered() {
        for folder in ["", "a/", "a/b c/", "zażółć/2026/"] {
            assert_eq!(real_folder(folder), folder);
        }
        // An upload to these would go somewhere else.
        for folder in ["a//", " a/", "a /", r"a\b/", "a/../"] {
            assert_ne!(real_folder(folder), folder);
        }
        assert_eq!(real_folder("/a//b"), "a/b/");
    }

    #[test]
    fn the_summary_admits_what_is_missing() {
        assert_eq!(summary(1, 0, 0, false), "1 folder · 0 files");
        assert!(summary(3, 12, 1, false).ends_with("1 folder with a name that uploads cannot use"));
        assert!(summary(3, 20_000, 0, true).contains("more in here than was read"));
    }
}
