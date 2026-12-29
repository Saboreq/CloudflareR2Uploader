//! What can be done with the selected objects.

use std::{path::PathBuf, rc::Rc, sync::Arc};

use tokio::sync::oneshot;
use uploader_core::{
    activity::{Action, Outcome, Record},
    browser::Item,
    bulk, format, object_key,
};
use uploader_platform::{dialogs as native, locale, shell};
use uploader_r2::{
    Connection, Error,
    download::{self, Answer, Downloaded, Existing},
    operations::{Deleted, Entry, Failure, Plan},
};

use super::amount;
use crate::{
    ButtonKind,
    app::{App, on_ui},
    dialogs::Dialog,
};

/// More lines than this are of no use in a message.
const MOST_FAILURES: usize = 200;

/// The list as it was when a job began.
struct View {
    generation: u64,
    prefix: String,
    selected: Vec<String>,
}

/// The bucket something was done in. The user may choose another one before it ends.
#[derive(Clone)]
struct Place {
    bucket: String,
    profile_id: String,
}

impl Place {
    fn record(&self, action: Action, outcome: Outcome, target: impl Into<String>) -> Record {
        let mut record = Record::new(action, outcome, target);
        record.bucket.clone_from(&self.bucket);
        record.profile_id.clone_from(&self.profile_id);
        record
    }
}

fn failure_lines(failures: &[Failure]) -> String {
    let lines = failures.iter().take(MOST_FAILURES);
    let mut lines: Vec<String> = lines
        .map(|failure| format!("{}\n    {}", failure.key, failure.message))
        .collect();
    if failures.len() > MOST_FAILURES {
        lines.push(format!("and {} more", failures.len() - MOST_FAILURES));
    }
    lines.join("\n")
}

/// The question before something is deleted. The numbers are those of the objects found, not of the rows.
fn delete_question(selection: &[Item], plan: &Plan, bucket: &str) -> Dialog {
    let objects = amount(plan.entries.len(), "object");
    let place = match plan.selected_folders {
        0 => String::new(),
        1 => " This includes everything in the selected folder.".to_owned(),
        folders => format!(" This includes everything in {folders} selected folders."),
    };
    let message = format!(
        "This permanently removes {objects} ({}) from {bucket}.{place} R2 has no recycle bin, so \
         this cannot be undone.",
        format::size(plan.total_bytes)
    );
    let delete = format!("Delete {objects}");
    let dialog = Dialog::new(format!("{delete}?"), message).buttons(&[
        (&delete, ButtonKind::DangerFilled),
        ("Cancel", ButtonKind::Normal),
    ]);
    match selection {
        [item] => dialog.subject(item.key.clone()),
        _ => dialog,
    }
}

/// One entry of the history for each selected item, as in 1.x. An item failed if a part of it did.
fn delete_outcome(item: &Item, result: &Deleted) -> Outcome {
    let is_part = |failure: &&Failure| {
        failure.key == item.key || item.is_folder && failure.key.starts_with(&item.key)
    };
    if result.failures.iter().any(|failure| is_part(&failure)) {
        Outcome::Failed
    } else if result.cancelled {
        Outcome::Cancelled
    } else {
        Outcome::Success
    }
}

fn download_summary(result: &Downloaded) -> String {
    let mut text = format!(
        "{} downloaded · {}",
        amount(result.count, "object"),
        format::size(result.bytes)
    );
    if result.skipped > 0 {
        text += &format!(" · {} skipped", result.skipped);
    }
    text
}

fn check_folder(folder: &str, item: &Item) -> Option<String> {
    let folder = object_key::normalize_prefix(folder.trim());
    let target = object_key::child_of(&folder, &item.name, item.is_folder);
    if target == item.key {
        // The dialog begins with this folder, so it is not called a mistake. Nothing will happen.
        return None;
    }
    if item.is_folder && object_key::is_same_or_inside(&item.key, &folder) {
        return Some("A folder cannot be moved into itself.".to_owned());
    }
    object_key::validate(target.trim_end_matches('/')).err()
}

impl App {
    /// The bucket for the next step, or a message that it is not set up.
    fn files_connection(self: &Rc<Self>) -> Option<(Connection, Place)> {
        match self.connection() {
            Ok(connection) => {
                let place = Place {
                    bucket: connection.bucket().to_owned(),
                    profile_id: self.settings().active_bucket_profile_id,
                };
                Some((connection, place))
            }
            Err(error) => {
                self.show_error(error.explain().to_string());
                None
            }
        }
    }

    /// Tells what went wrong. If the window is closed, it waits there.
    fn show_failure(self: &Rc<Self>, title: &str, error: &Error) {
        let mut dialog = Dialog::error(error);
        dialog.data.title = title.into();
        dialog.data.message = error.explain().to_string().into();
        self.log.warning("Files.Operation", &error.to_string());
        self.tell(dialog);
    }

    fn show_failures(self: &Rc<Self>, title: &str, message: String, failures: &[Failure]) {
        let mut dialog = Dialog::message(title, message);
        dialog.data.is_error = true;
        dialog.data.details = failure_lines(failures).into();
        self.tell(dialog);
    }

    /// Loads the list again, unless the user went to another bucket or folder.
    /// Leaves a selection alone that was made meanwhile, so that the next key never acts on something the
    /// user did not choose.
    fn reload_after(self: &Rc<Self>, began: &View, select: Option<String>) {
        let now = self.current_view();
        if now.generation != began.generation || now.prefix != began.prefix {
            return;
        }
        if now.selected == began.selected {
            self.reload_files(select);
        } else {
            let [only] = &now.selected[..] else {
                return self.reload_files(None);
            };
            self.reload_files(Some(only.clone()));
        }
    }

    /// What the user looks at.
    fn current_view(&self) -> View {
        let selected = self.selected_items();
        View {
            generation: self.generation(),
            prefix: self.files.prefix.borrow().clone(),
            selected: selected.into_iter().map(|item| item.key).collect(),
        }
    }

    // New folder, rename and move

    /// Asks for a name or folder until its target is free, and returns the target. Nothing on R2 is ever
    /// replaced by this app without a question. `current` is the key to move, if any.
    async fn ask_for_target(
        self: &Rc<Self>,
        connection: &Connection,
        current: &str,
        first: &str,
        dialog: impl Fn(&str, Option<String>) -> Dialog,
        target: impl Fn(&str) -> String,
    ) -> Option<String> {
        let mut text = first.to_owned();
        let mut taken = None;
        loop {
            let reply = self.ask(dialog(&text, taken.take())).await?;
            if reply.button != 0 {
                return None;
            }
            if !current.is_empty() && reply.text == first {
                // Keys may contain spaces and slashes that would get lost, so this is not a new name.
                return None;
            }
            text = reply.text.trim().to_owned();
            let target = target(&text);
            if target == current {
                return None;
            }
            let job = self.begin_job("Checking the name…")?;
            let (connection, cancel) = (connection.clone(), job.cancel.clone());
            let name = target.clone();
            let exists = self
                .run(async move { connection.name_exists(&name, &cancel).await })
                .await;
            drop(job);
            match exists {
                Ok(false) => return Some(target),
                Ok(true) => taken = Some(text.clone()),
                Err(Error::Cancelled) => return None,
                Err(error) => {
                    self.show_failure("The name could not be checked", &error);
                    return None;
                }
            }
        }
    }

    pub fn new_folder(self: &Rc<Self>) {
        if self.files.is_loading.get() || !self.files.is_loaded.get() {
            return;
        }
        let Some((connection, place)) = self.files_connection() else {
            return;
        };
        let prefix = self.files.prefix.borrow().clone();
        let began = self.current_view();
        let app = self.clone();
        self.spawn(async move {
            let dialog = |text: &str, taken: Option<String>| {
                let mut dialog = Dialog::new("New folder", "")
                    .input("Folder name", text, None, name_check(None, taken))
                    .buttons(&[
                        ("Create", ButtonKind::Primary),
                        ("Cancel", ButtonKind::Normal),
                    ]);
                dialog.data.placeholder = "release-notes".into();
                dialog.data.hint = "R2 has no real folders. This creates an empty object that \
                                    makes the folder appear."
                    .into();
                dialog
            };
            let target = |name: &str| format!("{prefix}{name}/");
            let folder = app
                .ask_for_target(&connection, "", "", dialog, target)
                .await;
            let Some(folder) = folder else { return };
            let Some(job) = app.begin_job("Creating the folder…") else {
                return;
            };
            let (key, cancel) = (folder.clone(), job.cancel.clone());
            let result = app
                .run(async move { connection.create_folder(&key, &cancel).await })
                .await;
            drop(job);
            match result {
                Ok(()) => {
                    app.show_success("Folder created");
                    app.record(place.record(Action::NewFolder, Outcome::Success, &folder));
                    app.reload_after(&began, Some(folder));
                }
                Err(Error::Cancelled) => app.reload_after(&began, None),
                Err(error) => {
                    app.show_failure("The folder could not be created", &error);
                }
            }
        });
    }

    pub fn rename_selected(self: &Rc<Self>) {
        let [item] = &*self.selected_items() else {
            return;
        };
        let Some((connection, place)) = self.files_connection() else {
            return;
        };
        let item = item.clone();
        let prefix = self.files.prefix.borrow().clone();
        let app = self.clone();
        self.spawn(async move {
            let stem = match item.name.rfind('.') {
                Some(dot) if dot > 0 && !item.is_folder => Some(dot),
                _ => None,
            };
            let dialog = |text: &str, taken: Option<String>| {
                let title = if item.is_folder {
                    "Rename folder"
                } else {
                    "Rename object"
                };
                // Only a name that was not edited yet has a useful start to select.
                let selection = stem.filter(|_| text == item.name);
                let check = name_check(Some(item.name.clone()), taken);
                let mut dialog = Dialog::new(title, "")
                    .input("New name", text, selection, check)
                    .buttons(&[
                        ("Rename", ButtonKind::Primary),
                        ("Cancel", ButtonKind::Normal),
                    ]);
                dialog.data.mono = true;
                if item.is_folder {
                    dialog.data.hint = "Every object in the folder is copied to the new name. \
                                        Then the originals are deleted."
                        .into();
                }
                dialog
            };
            let slash = if item.is_folder { "/" } else { "" };
            let target = |name: &str| format!("{prefix}{name}{slash}");
            let target = app
                .ask_for_target(&connection, &item.key, &item.name, dialog, target)
                .await;
            if let Some(target) = target {
                app.move_to(&connection, &place, Action::Rename, &item, target)
                    .await;
            }
        });
    }

    pub fn move_selected(self: &Rc<Self>) {
        let [item] = &*self.selected_items() else {
            return;
        };
        let Some((connection, place)) = self.files_connection() else {
            return;
        };
        let item = item.clone();
        let prefix = self.files.prefix.borrow().clone();
        let app = self.clone();
        self.spawn(async move {
            let dialog = |text: &str, taken: Option<String>| {
                let moved = item.clone();
                let check = move |folder: &str| {
                    if taken.as_deref() == Some(folder.trim()) {
                        return Some(format!("There is already a \"{}\" there.", moved.name));
                    }
                    check_folder(folder, &moved)
                };
                let mut dialog = Dialog::new("Move to", "")
                    .subject(item.key.clone())
                    .input("Destination folder", text, None, check)
                    .buttons(&[
                        ("Move", ButtonKind::Primary),
                        ("Cancel", ButtonKind::Normal),
                    ]);
                dialog.data.mono = true;
                dialog.data.placeholder = "assets/builds/".into();
                dialog.data.hint = "Leave it empty for the top of the bucket.".into();
                dialog
            };
            let target = |folder: &str| object_key::child_of(folder, &item.name, item.is_folder);
            let target = app
                .ask_for_target(&connection, &item.key, &prefix, dialog, target)
                .await;
            if let Some(target) = target {
                app.move_to(&connection, &place, Action::Move, &item, target)
                    .await;
            }
        });
    }

    /// Moves or renames one item. The target is known to be free.
    async fn move_to(
        self: &Rc<Self>,
        connection: &Connection,
        place: &Place,
        action: Action,
        item: &Item,
        target: String,
    ) {
        let is_rename = action == Action::Rename;
        let title = if is_rename {
            "Renaming…"
        } else {
            "Moving…"
        };
        let Some(job) = self.begin_job(title) else {
            return;
        };
        let began = self.current_view();
        let (connection, source) = (connection.clone(), item.clone());
        let (to, cancel, report) = (target.clone(), job.cancel.clone(), job.report());
        let result = self
            .run(async move { connection.copy(&source, &to, true, &report, &cancel).await })
            .await;
        drop(job);
        let outcome = match &result {
            Ok(_) => Outcome::Success,
            Err(Error::Cancelled) => Outcome::Cancelled,
            Err(_) => Outcome::Failed,
        };
        let mut record = place.record(action, outcome, &item.key);
        record.secondary_target.clone_from(&target);
        if result.is_ok() && !item.is_folder {
            record.size = Some(item.size);
        }
        if let Err(error) = &result
            && outcome == Outcome::Failed
        {
            record.error_code = error.code().to_owned();
            record.error_message = error.explain().headline;
        }
        self.record(record);
        // The list changed in any case, because a part may have been done.
        self.reload_after(&began, is_rename.then(|| target.clone()));
        match result {
            Ok(_) => self.show_success(if is_rename { "Renamed" } else { "Moved" }),
            Err(Error::Cancelled) => {
                let title = if is_rename {
                    "The rename was stopped"
                } else {
                    "The move was stopped"
                };
                let message = "No object was lost, but some may now be in both places.";
                let places = format!("{}\n{target}", item.key);
                self.tell(Dialog::message(title, message).subject(places));
            }
            Err(error) => {
                let title = if is_rename {
                    "The rename could not be completed"
                } else {
                    "The move could not be completed"
                };
                if item.is_folder {
                    let message = format!(
                        "{}\n\nNo object was lost, but some may now be in both places.",
                        error.explain()
                    );
                    let places = format!("{}\n{target}", item.key);
                    let mut dialog = Dialog::error(&error).subject(places);
                    dialog.data.title = title.into();
                    dialog.data.message = message.into();
                    self.tell(dialog);
                } else {
                    self.show_failure(title, &error);
                }
            }
        }
    }

    // Delete

    pub fn delete_selected(self: &Rc<Self>) {
        let selection = self.selected_items();
        if selection.is_empty() {
            return;
        }
        let Some((connection, place)) = self.files_connection() else {
            return;
        };
        let began = self.current_view();
        let app = self.clone();
        self.spawn(async move {
            let plan = app.plan(&connection, &selection).await;
            let Some(plan) = plan else { return };
            if plan.entries.is_empty() {
                app.show_info("There was nothing left to delete");
                app.reload_after(&began, None);
                return;
            }
            if app.settings().confirm_deletes {
                let question = delete_question(&selection, &plan, connection.bucket());
                if app.ask(question).await.map(|reply| reply.button) != Some(0) {
                    return;
                }
            }
            let Some(job) = app.begin_job("Deleting…") else {
                return;
            };
            let total = plan.entries.len();
            let (cancel, report) = (job.cancel.clone(), job.report());
            let result = app
                .run(async move { connection.delete(&plan, &report, &cancel).await })
                .await;
            drop(job);
            let result = match result {
                Ok(result) => result,
                Err(error) => {
                    app.show_failure("The delete could not be completed", &error);
                    return;
                }
            };
            for item in &selection {
                let mut record =
                    place.record(Action::Delete, delete_outcome(item, &result), &item.key);
                record.size = (!item.is_folder).then_some(item.size);
                app.record(record);
            }
            app.reload_after(&began, None);
            let deleted = format!("{} deleted", amount(result.count, "object"));
            if !result.failures.is_empty() {
                let message = format!(
                    "{} of {} could not be deleted.",
                    result.failures.len(),
                    amount(total, "object")
                );
                app.show_failures(
                    "Some objects could not be deleted",
                    message,
                    &result.failures,
                );
            } else if result.cancelled {
                app.show_info(format!("Stopped. {deleted}."));
            } else {
                app.show_success(deleted);
            }
        });
    }

    /// Finds every object in the selection. Nothing means that the user stopped it or that it failed.
    async fn plan(self: &Rc<Self>, connection: &Connection, selection: &[Item]) -> Option<Plan> {
        let job = self.begin_job("Counting objects…")?;
        let (connection, selection) = (connection.clone(), selection.to_vec());
        let (cancel, report) = (job.cancel.clone(), job.report());
        let result = self
            .run(async move { connection.plan(&selection, &report, &cancel).await })
            .await;
        // An answer that arrives just after Cancel must not lead to another question.
        let is_cancelled = job.cancel.is_cancelled();
        drop(job);
        match result {
            _ if is_cancelled => None,
            Ok(plan) => Some(plan),
            Err(error) => {
                self.show_failure("The selection could not be read", &error);
                None
            }
        }
    }

    // Download

    pub fn download_selected(self: &Rc<Self>) {
        self.choose_folder_and_download(Existing::Ask);
    }

    /// Replaces files on this PC. One object goes to a file of the user's choice.
    pub fn download_over(self: &Rc<Self>) {
        let selection = self.selected_items();
        let [item] = &*selection else {
            self.choose_folder_and_download(Existing::Overwrite);
            return;
        };
        if item.is_folder {
            self.choose_folder_and_download(Existing::Overwrite);
            return;
        }
        let item = item.clone();
        let owner = self.window_handle();
        let app = self.clone();
        self.spawn(async move {
            let name = bulk::safe_segments(&item.name).pop().unwrap_or_default();
            let target = app
                .run_blocking(move || {
                    native::save_file(owner, "Choose where to save the file", &name)
                })
                .await;
            if let Some(target) = target {
                app.download_one(item, target).await;
            }
        });
    }

    fn choose_folder_and_download(self: &Rc<Self>, existing: Existing) {
        let selection = self.selected_items();
        if selection.is_empty() {
            return;
        }
        let owner = self.window_handle();
        let app = self.clone();
        self.spawn(async move {
            let folder = app
                .run_blocking(move || {
                    native::pick_folder(owner, "Choose where to save the selected objects")
                })
                .await;
            if let Some(folder) = folder {
                app.download_to(selection, folder, existing).await;
            }
        });
    }

    /// Downloads one object to `target` and replaces what is there. The Windows dialog has asked already.
    pub async fn download_one(self: &Rc<Self>, item: Item, target: PathBuf) {
        let Some((connection, place)) = self.files_connection() else {
            return;
        };
        let Some(job) = self.begin_job("Downloading…") else {
            return;
        };
        let entry = Entry {
            key: item.key.clone(),
            size: item.size,
            modified: item.modified,
            etag: item.etag.clone(),
            relative: item.name.clone(),
        };
        let (cancel, report) = (job.cancel.clone(), Arc::new(job.report()));
        let result = self
            .run(async move {
                connection
                    .download_file(&entry, &target, report, &cancel)
                    .await
            })
            .await;
        drop(job);
        let outcome = match &result {
            Ok(()) => Outcome::Success,
            Err(Error::Cancelled) => Outcome::Cancelled,
            Err(_) => Outcome::Failed,
        };
        let mut record = place.record(Action::Download, outcome, &item.key);
        record.size = result.is_ok().then_some(item.size);
        if let Err(error) = &result
            && outcome == Outcome::Failed
        {
            record.error_code = error.code().to_owned();
            record.error_message = error.explain().headline;
        }
        self.record(record);
        match result {
            Ok(()) => {
                self.show_success(format!("1 object downloaded · {}", format::size(item.size)))
            }
            Err(Error::Cancelled) => self.show_info("The download was stopped"),
            Err(error) => {
                self.show_failure("The download could not be completed", &error);
            }
        }
    }

    pub async fn download_to(
        self: &Rc<Self>,
        selection: Vec<Item>,
        folder: PathBuf,
        existing: Existing,
    ) {
        let Some((connection, place)) = self.files_connection() else {
            return;
        };
        let Some(plan) = self.plan(&connection, &selection).await else {
            return;
        };
        if plan.entries.is_empty() {
            self.show_info("There was nothing left to download");
            return;
        }
        let Some(job) = self.begin_job("Downloading…") else {
            return;
        };
        let total = plan.entries.len();
        let cancel = job.cancel.clone();
        let stop = cancel.clone();
        let ask: download::Ask = Arc::new(move |path| {
            let (sender, answer) = oneshot::channel();
            let stop = stop.clone();
            on_ui(move |app| {
                let asking = app.clone();
                app.spawn(async move {
                    if !asking.ask_about_local_file(path, sender).await {
                        stop.cancel();
                    }
                });
            });
            // Without a user interface nothing may be overwritten.
            let skip = Answer {
                action: Existing::Skip,
                apply_to_all: false,
            };
            Box::pin(async move { answer.await.unwrap_or(skip) })
        });
        let report = Arc::new(job.report());
        let result = self
            .run(async move {
                connection
                    .download(&plan, &folder, existing, ask, report, &cancel)
                    .await
            })
            .await;
        drop(job);
        let outcome = if !result.failures.is_empty() {
            Outcome::Failed
        } else if result.cancelled {
            Outcome::Cancelled
        } else {
            Outcome::Success
        };
        let target = match &*selection {
            [item] => item.key.clone(),
            items => amount(items.len(), "object"),
        };
        let mut record = place.record(Action::Download, outcome, target);
        record.size = Some(result.bytes);
        self.record(record);
        if !result.failures.is_empty() {
            let message = format!(
                "{} of {} failed. {}.",
                result.failures.len(),
                amount(total, "object"),
                download_summary(&result)
            );
            self.show_failures(
                "Some objects could not be downloaded",
                message,
                &result.failures,
            );
        } else if result.cancelled {
            self.show_info(format!("Stopped. {}", download_summary(&result)));
        } else {
            self.show_success(download_summary(&result));
        }
    }

    /// Returns false if the user closed the question, which stops the download.
    async fn ask_about_local_file(
        self: &Rc<Self>,
        path: PathBuf,
        mut answer: oneshot::Sender<Answer>,
    ) -> bool {
        let file = path.clone();
        let about = self
            .run_blocking(move || {
                let size = file.metadata().ok()?.len();
                Some((size, download::modified(&file)))
            })
            .await;
        let message = match about {
            Some((size, modified)) => format!(
                "The file on this PC: {}{}",
                format::size(size),
                modified.map_or_else(String::new, |time| format!(", {}", locale::date_time(time)))
            ),
            None => String::new(),
        };
        let dialog = Dialog::new("This file already exists", message)
            .subject(path.to_string_lossy())
            .option("Do the same for all other files in this download")
            .buttons(&[
                ("Keep both", ButtonKind::Primary),
                ("Skip", ButtonKind::Normal),
                ("Overwrite", ButtonKind::Danger),
            ]);
        // The download may be cancelled while the question is open.
        let Some(reply) = self.ask_until(dialog, answer.closed()).await else {
            return false;
        };
        let _ = answer.send(Answer {
            action: match reply.button {
                0 => Existing::Rename,
                1 => Existing::Skip,
                _ => Existing::Overwrite,
            },
            apply_to_all: reply.option,
        });
        true
    }

    // Keys and links

    pub fn copy_keys(self: &Rc<Self>) {
        let selection = self.selected_items();
        let keys: Vec<&str> = selection.iter().map(|item| item.key.as_str()).collect();
        match keys.len() {
            0 => {}
            1 => self.copy_text(keys[0], "Object key copied"),
            count => self.copy_text(&keys.join("\r\n"), &format!("{count} object keys copied")),
        }
    }

    pub fn copy_public_urls(self: &Rc<Self>) {
        let selection = self.selected_items();
        if selection.is_empty() {
            return;
        }
        let Some((connection, place)) = self.files_connection() else {
            return;
        };
        if self
            .settings()
            .active_profile()
            .public_base_url
            .trim()
            .is_empty()
        {
            let dialog = Dialog::message(
                "There is no public address",
                "This bucket has no public address in the settings, so a public link cannot be \
                 made. Add one in Settings, under Connection.",
            );
            let app = self.clone();
            self.spawn(async move {
                app.ask(dialog).await;
            });
            return;
        }
        let files: Vec<&Item> = selection.iter().filter(|item| !item.is_folder).collect();
        let urls = files
            .iter()
            .filter_map(|item| connection.public_url(&item.key));
        let urls: Vec<String> = urls.collect();
        let target = match &*files {
            [] => {
                self.show_error("Folders have no public links. Select one or more objects.");
                return;
            }
            [file] => {
                self.copy_text(&urls.join("\r\n"), "Public link copied");
                file.key.clone()
            }
            files => {
                let message = format!("{} public links copied", files.len());
                self.copy_text(&urls.join("\r\n"), &message);
                amount(files.len(), "object")
            }
        };
        self.record(place.record(Action::PublicLink, Outcome::Copied, target));
    }

    pub fn open_public_url(self: &Rc<Self>) {
        let [item] = &*self.selected_items() else {
            return;
        };
        let url = self
            .connection()
            .ok()
            .and_then(|connection| connection.public_url(&item.key));
        if let Some(url) = url.filter(|_| !item.is_folder)
            && !shell::open_url(&url)
        {
            self.show_error("The browser could not be opened.");
        }
    }

    pub fn create_temporary_link(self: &Rc<Self>) {
        let [item] = &*self.selected_items() else {
            return;
        };
        let item = item.clone();
        let Some((connection, place)) = self.files_connection().filter(|_| !item.is_folder) else {
            return;
        };
        let valid_for = self.settings().temporary_link_expiry();
        let app = self.clone();
        self.spawn(async move {
            let key = item.key.clone();
            let link = app
                .run(async move { connection.temporary_link(&key, valid_for).await })
                .await;
            let link = match link {
                Ok(link) => link,
                Err(error) => {
                    app.show_failure("The temporary link could not be created", &error);
                    return;
                }
            };
            app.record(place.record(Action::TemporaryLink, Outcome::Created, &item.key));
            let message = format!(
                "Anyone who has this link can download {} until {}. The link is not saved \
                 anywhere, so copy it now.",
                item.name,
                locale::date_time(link.expires)
            );
            // Stays open, because the link can be tried and copied, but not shown again.
            loop {
                let dialog = Dialog::new("Temporary link created", message.as_str())
                    .subject(link.url.as_str())
                    .buttons(&[
                        ("Copy link", ButtonKind::Primary),
                        ("Open in browser", ButtonKind::Normal),
                        ("Close", ButtonKind::Normal),
                    ]);
                match app.ask(dialog).await.map(|reply| reply.button) {
                    Some(0) => app.copy_text(&link.url, "Temporary link copied"),
                    Some(1) if !shell::open_url(&link.url) => {
                        app.show_error("The browser could not be opened.");
                    }
                    Some(1) => {}
                    _ => break,
                }
            }
        });
    }
}

/// Checks a new name. `current` is the name the item has, and `taken` one that was found to exist.
fn name_check(
    current: Option<String>,
    taken: Option<String>,
) -> impl Fn(&str) -> Option<String> + 'static {
    move |name| {
        let name = name.trim();
        if let Err(problem) = object_key::validate_leaf_name(name) {
            Some(problem.to_owned())
        } else if current.as_deref() == Some(name) {
            Some("Enter a different name.".to_owned())
        } else if taken.as_deref() == Some(name) {
            Some("A file or folder with this name already exists here.".to_owned())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str) -> Item {
        let is_folder = key.ends_with('/');
        Item {
            key: key.to_owned(),
            name: object_key::leaf_name(key, is_folder).to_owned(),
            is_folder,
            ..Item::default()
        }
    }

    #[test]
    fn names_are_checked_before_anything_is_sent() {
        let check = name_check(Some("a.txt".to_owned()), Some("b.txt".to_owned()));
        assert_eq!(check("c.txt"), None);
        for wrong in ["", "  ", "x/y", "a.txt", "b.txt", " b.txt "] {
            assert!(check(wrong).is_some(), "{wrong}");
        }
    }

    #[test]
    fn a_folder_cannot_be_moved_into_itself() {
        let folder = item("a/b/");
        assert_eq!(check_folder("", &folder), None);
        assert_eq!(check_folder("a/bc", &folder), None);
        for wrong in ["a/b", "a/b/c", "x//y", "x\\y"] {
            assert!(check_folder(wrong, &folder).is_some(), "{wrong}");
        }
        assert_eq!(check_folder("a", &item("a/b")), None);
        assert_eq!(check_folder("a/b", &item("a/b")), None);
    }

    #[test]
    fn the_question_has_the_true_numbers() {
        let entry = |key: &str| Entry {
            key: key.to_owned(),
            size: 1024,
            modified: None,
            etag: String::new(),
            relative: String::new(),
        };
        let plan = Plan {
            entries: vec![entry("a/b/1"), entry("a/b/2")],
            selected_folders: 1,
            total_bytes: 2048,
        };
        let data = delete_question(&[item("a/b/")], &plan, "storage").data;
        assert_eq!(data.title, "Delete 2 objects?");
        assert!(data.message.contains("2 objects (2.00 KB) from storage"));
        assert_eq!(data.subject, "a/b/");
    }

    #[test]
    fn only_items_with_a_failure_count_as_failed() {
        let failure = Failure {
            key: "a/b/c".to_owned(),
            message: "Denied".to_owned(),
        };
        let mut result = Deleted {
            count: 1,
            failures: vec![failure],
            cancelled: false,
        };
        assert_eq!(delete_outcome(&item("a/b/"), &result), Outcome::Failed);
        assert_eq!(delete_outcome(&item("a/b"), &result), Outcome::Success);
        result.cancelled = true;
        assert_eq!(delete_outcome(&item("x"), &result), Outcome::Cancelled);
    }

    #[test]
    fn long_lists_of_failures_are_cut() {
        let failure = |index| Failure {
            key: format!("key-{index}"),
            message: "Denied".to_owned(),
        };
        let failures: Vec<Failure> = (0..205).map(failure).collect();
        let text = failure_lines(&failures);
        assert!(text.starts_with("key-0\n    Denied\n") && text.ends_with("and 5 more"));
    }
}
