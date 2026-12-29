//! The panel next to the file list: what is known about the selection, and a preview.

use std::{
    cell::{Cell, RefCell},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    rc::Rc,
    sync::Arc,
    time::SystemTime,
};

use slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};
use uploader_core::{
    browser::{self, Item},
    bulk, format, object_key, text,
};
use uploader_platform::{is_document, locale, shell};
use uploader_r2::{CancellationToken, Error, browse::Details, operations::Entry, preview::Preview};

use crate::{
    Files, Inspector, MainWindow, MetaEntry, MetaGroup, PreviewState, TypeCount,
    app::{App, guarded},
    files::{amount, file_kind, row},
    upload::shown_name,
};

pub mod worker;

use worker::{Kind, Picture, Problem, Worker};

/// 1.x stored this width but always drew the panel 380 wide, so it was never the choice of the user.
const UNUSED_WIDTH: i32 = 360;
const WIDTH: i32 = 380;
/// Copies of objects that were opened from the preview take at most this much space, next to the newest.
const CACHE_SIZE: u64 = 100 << 20;
/// Rows of a large selection beyond this are only counted.
const MOST_ROWS: usize = 100;
/// Longer lines of text are cut on screen and end with "…". Copying takes all of it.
const LONGEST_LINE: usize = 2000;
const ZOOM_STEPS: [f32; 8] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0];

#[derive(Default)]
pub struct State {
    request: RefCell<CancellationToken>,
    /// Keys and versions of what is shown, or nothing if the panel has to be filled again.
    shown: RefCell<Option<Vec<(String, String)>>>,
    details: RefCell<Details>,
    /// What the preview process found in the file.
    picture: RefCell<Picture>,
    /// The process that has the PDF open.
    document: RefCell<Option<Worker>>,
    text: RefCell<String>,
    tab: Cell<Option<i32>>,
}

struct Fact {
    label: String,
    value: String,
    mono: bool,
    can_copy: bool,
}

impl Fact {
    fn new(label: &str, value: impl Into<String>) -> Self {
        Self {
            label: label.to_owned(),
            value: value.into(),
            mono: false,
            can_copy: false,
        }
    }

    /// A value people take to other programs.
    fn code(label: &str, value: impl Into<String>) -> Self {
        Self {
            mono: true,
            can_copy: true,
            ..Self::new(label, value)
        }
    }
}

type Group = (&'static str, Vec<Fact>);

/// "62,668", with the character that does not look like the decimal separator.
fn grouped(number: u64) -> String {
    let separator = if locale::decimal_separator() == "." {
        ','
    } else {
        '\u{A0}'
    };
    let digits = number.to_string();
    let mut result = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(separator);
        }
        result.push(digit);
    }
    result
}

fn describe_kind(item: &Item, content_type: &str, picture: &Picture) -> String {
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    if let Some(format) = mime.strip_prefix("image/") {
        let format = match format {
            "svg+xml" => "SVG".to_owned(),
            other => other.trim_start_matches("x-").to_uppercase(),
        };
        let color = picture.facts.iter().find(|(name, _)| name == "Color");
        let color = color.map_or_else(String::new, |(_, color)| format!(" · {color}"));
        return format!("{format} image{color}");
    }
    if mime.is_empty() {
        item.type_name()
    } else {
        format!("{} · {mime}", item.type_name())
    }
}

fn object_groups(item: &Item, details: &Details, picture: &Picture, is_public: bool) -> Vec<Group> {
    let size = format!(
        "{} ({} bytes)",
        format::size(details.size),
        grouped(details.size)
    );
    let mut facts = vec![
        Fact::new("Kind", describe_kind(item, &details.content_type, picture)),
        Fact::new("Size", size),
    ];
    if picture.pages > 0 && !picture.facts.is_empty() {
        let size = format!("{} × {} px", picture.full_width, picture.full_height);
        facts.push(Fact::new("Dimensions", size));
    } else if picture.pages > 0 {
        facts.push(Fact::new("Pages", picture.pages.to_string()));
    }
    let modified = details.modified.or(item.modified);
    facts.push(Fact::new(
        "Modified",
        modified.map_or_else(|| "—".to_owned(), locale::date_time),
    ));
    let mut object = vec![Fact::code("Key", &item.key)];
    if !details.etag.is_empty() {
        object.push(Fact::code("ETag", &details.etag));
    }
    let class = match details.storage_class.as_str() {
        "" | "STANDARD" => "Standard",
        class => class,
    };
    object.push(Fact::new("Storage class", class));
    let visibility = if is_public {
        "Public URL configured"
    } else {
        "No public URL"
    };
    object.push(Fact::new("Visibility", visibility));
    vec![("FILE DETAILS", facts), ("OBJECT", object)]
}

fn folder_groups(item: &Item, bucket: &str) -> Vec<Group> {
    vec![
        ("DETAILS", vec![Fact::new("Kind", "Folder")]),
        (
            "OBJECTS IN THIS FOLDER",
            vec![
                Fact::code("Start with", &item.key),
                Fact::new("Bucket", bucket),
            ],
        ),
    ]
}

fn metadata_groups(details: &Details, picture: &Picture) -> Vec<Group> {
    let mut headers = Vec::new();
    for (label, value) in [
        ("Content type", details.content_type.clone()),
        ("Content length", grouped(details.size)),
        ("Cache control", details.cache_control.clone()),
        ("Content disposition", details.content_disposition.clone()),
        ("Content encoding", details.content_encoding.clone()),
        ("Content language", details.content_language.clone()),
        ("Expires", details.expires.clone()),
        ("Version", details.version_id.clone()),
    ] {
        if !value.trim().is_empty() {
            headers.push(Fact::new(label, value));
        }
    }
    let checksums = details.checksums.iter();
    headers.extend(checksums.map(|(name, value)| Fact::code(name, value)));
    let custom = details.custom.iter();
    let custom = custom
        .map(|(name, value)| Fact::code(name, value))
        .collect();
    let extracted = picture.facts.iter();
    let extracted = extracted
        .map(|(name, value)| Fact::new(name, value))
        .collect();
    let groups: [Group; 3] = [
        ("STANDARD HEADERS", headers),
        ("CUSTOM METADATA", custom),
        ("FROM THE FILE", extracted),
    ];
    groups
        .into_iter()
        .filter(|(_, facts)| !facts.is_empty())
        .collect()
}

fn groups_text(groups: &[Group]) -> String {
    let facts = groups.iter().flat_map(|(_, facts)| facts);
    let lines = facts.map(|fact| format!("{}: {}", fact.label, fact.value));
    lines.collect::<Vec<_>>().join("\r\n")
}

fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(items.into_iter().collect::<VecModel<T>>()))
}

fn shown_groups(groups: Vec<Group>) -> ModelRc<MetaGroup> {
    model(groups.into_iter().map(|(title, facts)| MetaGroup {
        title: title.into(),
        entries: model(facts.into_iter().map(|fact| MetaEntry {
            label: fact.label.into(),
            value: fact.value.into(),
            mono: fact.mono,
            can_copy: fact.can_copy,
        })),
    }))
}

/// The short label next to the name, such as "PNG".
fn badge(item: &Item) -> String {
    let extension = text::extension(&item.name).trim_start_matches('.');
    if item.is_folder || extension.is_empty() || extension.chars().count() > 5 {
        String::new()
    } else {
        extension.to_uppercase()
    }
}

/// The selection by type, the largest first.
fn count_types(selection: &[Item]) -> Vec<TypeCount> {
    let mut types: Vec<(String, browser::Selection)> = Vec::new();
    for item in selection {
        let name = item.type_name();
        let one = browser::summarize([item]);
        match types.iter_mut().find(|(known, _)| *known == name) {
            Some((_, sum)) => {
                sum.files += one.files;
                sum.folders += one.folders;
                sum.size += one.size;
            }
            None => types.push((name, one)),
        }
    }
    types.sort_by(|(a, one), (b, two)| {
        let by_size = two.size.cmp(&one.size);
        by_size.then_with(|| locale::compare(a, b))
    });
    types
        .into_iter()
        .map(|(name, sum)| TypeCount {
            name: name.into(),
            count: if sum.folders > 0 {
                amount(sum.folders, "folder")
            } else {
                amount(sum.files, "object")
            }
            .into(),
            size: if sum.folders > 0 {
                "—".to_owned()
            } else {
                format::size(sum.size)
            }
            .into(),
        })
        .collect()
}

/// Returns the picture in this size, in pixels of the screen. Enlarging is left to the renderer.
fn shrink(picture: Image, width: f32, height: f32) -> Image {
    let (width, height) = (
        width.round().max(1.0) as u32,
        height.round().max(1.0) as u32,
    );
    let Some(pixels) = picture.to_rgba8() else {
        return picture;
    };
    if width >= pixels.width() || height >= pixels.height() {
        return picture;
    }
    let source = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
        pixels.width(),
        pixels.height(),
        pixels.as_bytes(),
    );
    let Some(source) = source else {
        return picture;
    };
    let small = image::imageops::resize(&source, width, height, image::imageops::Triangle);
    Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&small, width, height))
}

fn next_zoom(current: f32, larger: bool) -> f32 {
    let mut steps = ZOOM_STEPS.into_iter();
    if larger {
        steps.find(|step| *step > current + 0.001)
    } else {
        steps.rfind(|step| *step < current - 0.001)
    }
    .unwrap_or(if larger { 4.0 } else { current.min(0.25) })
}

/// The lines for display, and the number of columns the longest one needs.
fn lines(text: &str) -> (Vec<SharedString>, usize) {
    let mut widest = 0;
    let lines = text.lines().map(|line| {
        let line = line.replace('\t', "    ");
        let start = text::truncate_utf16(&line, LONGEST_LINE);
        let line = if start.len() < line.len() {
            format!("{start}…")
        } else {
            line
        };
        // Letters of many scripts are twice as wide.
        let columns = line.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
        widest = widest.max(columns);
        SharedString::from(line)
    });
    let lines = lines.collect();
    (lines, widest)
}

fn problem_text(kind: Kind, problem: Problem) -> (&'static str, &'static str) {
    match (kind, problem) {
        (_, Problem::NeedsPassword) => (
            "This PDF is protected",
            "It needs a password. Download it to open it.",
        ),
        (_, Problem::TooLarge) => (
            "This file is too complex for a preview",
            "Download it to open it.",
        ),
        (Kind::Image, _) => (
            "This image could not be read",
            "It may be damaged or of another type. Download it to open it.",
        ),
        (Kind::Pdf, _) => (
            "This PDF could not be read",
            "It may be damaged. Download it to open it.",
        ),
    }
}

/// Removes the copies an earlier run of the app left behind, which are older than `start`. Everything in
/// this folder belongs to this app.
pub fn clean_cache(folder: &Path, start: SystemTime) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let changed = entry.metadata().and_then(|data| data.modified());
        if changed.is_ok_and(|time| time < start) {
            // A copy that is still open stays until the next time.
            let path = entry.path();
            let _ = if path.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            };
        }
    }
}

/// Removes copies, the oldest first, until the others need no more than `limit` bytes. `keep` stays.
fn limit_cache(folder: &Path, keep: &Path, limit: u64) {
    let copies = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut copies: Vec<_> = copies
        .map(|entry| entry.path())
        .filter(|path| path != keep)
        .map(|path| {
            let (files, _) = uploader_core::paths::files_below(&path);
            let size: u64 = files
                .iter()
                .filter_map(|file| Some(file.metadata().ok()?.len()))
                .sum();
            let changed = path.metadata().and_then(|data| data.modified()).ok();
            (changed, path, size)
        })
        .collect();
    copies.sort();
    let mut total: u64 = copies.iter().map(|(_, _, size)| size).sum();
    for (_, path, size) in copies {
        if total <= limit {
            break;
        }
        if fs::remove_dir_all(path).is_ok() {
            total -= size;
        }
    }
}

/// Removes all copies when the app ends. One that is still open goes at the next start.
pub fn remove_cache(folder: &Path) {
    let _ = fs::remove_dir_all(folder);
}

/// Decodes a picture in another process, which ends at once if `cancel` is.
async fn decode(
    kind: Kind,
    bytes: Vec<u8>,
    cancel: CancellationToken,
) -> Option<Result<(Picture, Worker), Problem>> {
    let work = async {
        let mut worker = Worker::start(kind, &bytes).await?;
        drop(bytes);
        let picture = worker.page(0).await?;
        Ok((picture, worker))
    };
    tokio::select! {
        () = cancel.cancelled() => None,
        result = work => Some(result),
    }
}

impl App {
    pub fn connect_inspector(self: &Rc<Self>, window: &MainWindow) {
        let panel = window.global::<Inspector>();
        macro_rules! on {
            ($setter:ident, |$app:ident $(, $argument:ident)*| $body:expr) => {
                let weak = Rc::downgrade(self);
                panel.$setter(move |$($argument),*| {
                    if let Some($app) = weak.upgrade() {
                        guarded(|| {
                            $body;
                        });
                    }
                });
            };
        }
        on!(on_set_tab, |app, tab| {
            app.inspector.tab.set(Some(tab));
            app.change_settings(|settings| settings.details_selected_tab = tab);
        });
        on!(on_set_width, |app, width| {
            app.change_settings(|settings| settings.details_panel_width = width.round() as i32);
        });
        on!(on_retry, |app| {
            app.inspector.shown.take();
            app.show_in_inspector();
        });
        on!(on_copy, |app, label, value| app
            .copy_text(&value, &format!("{label} copied")));
        on!(on_copy_metadata, |app| app.copy_metadata());
        on!(on_copy_preview_text, |app| {
            let text = app.inspector.text.borrow().clone();
            app.copy_text(&text, "Text copied");
        });
        on!(on_open_preview, |app| app.open_preview());
        on!(on_turn_page, |app, by| app.turn_pdf_page(by));
        panel.on_next_zoom(next_zoom);
        panel.on_image_at(shrink);

        let settings = self.settings();
        let width = match settings.details_panel_width {
            UNUSED_WIDTH => WIDTH,
            width => width,
        };
        panel.set_width(width as f32);
        let tab = self.inspector.tab.get();
        panel.set_tab(tab.unwrap_or(settings.details_selected_tab));
        window
            .global::<Files>()
            .set_inspector_open(settings.details_panel_visible);
    }

    pub fn toggle_inspector(self: &Rc<Self>) {
        let is_open = !self.settings().details_panel_visible;
        self.change_settings(|settings| settings.details_panel_visible = is_open);
        if let Some(window) = self.window() {
            window.global::<Files>().set_inspector_open(is_open);
        }
        self.show_in_inspector();
    }

    /// Ends the preview process and frees the picture. The panel fills itself again when it is needed.
    pub fn release_preview(&self) {
        let state = &self.inspector;
        state.request.borrow().cancel();
        state.shown.take();
        self.clear_preview();
    }

    fn clear_preview(&self) {
        let state = &self.inspector;
        state.document.take();
        state.picture.take();
        state.text.take();
        if let Some(window) = self.window() {
            let panel = window.global::<Inspector>();
            panel.set_image(Image::default());
            panel.set_lines(ModelRc::default());
            panel.set_note(Default::default());
            panel.set_truncated(false);
            panel.set_page(0);
            panel.set_pages(0);
            panel.set_page_loading(false);
            panel.set_can_open(false);
            panel.set_zoom(0.0);
        }
    }

    /// Shows the selected items, unless they are shown already.
    pub fn show_in_inspector(self: &Rc<Self>) {
        let Some(window) = self.window() else {
            return;
        };
        if !self.settings().details_panel_visible {
            self.release_preview();
            return;
        }
        let selection = self.selected_items();
        let state = &self.inspector;
        let identity = selection
            .iter()
            .map(|item| (item.key.clone(), item.etag.clone()));
        let identity = Some(identity.collect());
        if *state.shown.borrow() == identity {
            return;
        }
        self.release_preview();
        *state.shown.borrow_mut() = identity;
        let panel = window.global::<Inspector>();
        panel.set_selected(selection.len() as i32);
        panel.set_error(Default::default());
        panel.set_groups(ModelRc::default());
        panel.set_metadata(ModelRc::default());
        panel.set_public_url(Default::default());
        match &*selection {
            [] => {}
            [item] => self.show_one(&panel, item),
            items => self.show_many(&panel, items),
        }
    }

    fn show_many(&self, panel: &Inspector, items: &[Item]) {
        let summary = browser::summarize(items);
        let prefix = object_key::parent_prefix(&items[0].key);
        panel.set_stem(format!("{} selected", amount(items.len(), "item")).into());
        panel.set_tail(Default::default());
        panel.set_subtitle(if prefix.is_empty() {
            "Top of the bucket".into()
        } else {
            prefix.into()
        });
        panel.set_badge(Default::default());
        panel.set_total_size(format::size(summary.size).into());
        panel.set_total_count(items.len().to_string().into());
        panel.set_types(model(count_types(items)));
        panel.set_items(model(
            items.iter().take(MOST_ROWS).map(|item| row(item, false)),
        ));
        let more = items.len().saturating_sub(MOST_ROWS);
        panel.set_more_items(if more > 0 {
            format!("and {} more", amount(more, "item")).into()
        } else {
            Default::default()
        });
    }

    fn show_one(self: &Rc<Self>, panel: &Inspector, item: &Item) {
        let (stem, tail) = shown_name(&item.name);
        panel.set_stem(stem);
        panel.set_tail(tail);
        panel.set_subtitle(item.key.as_str().into());
        panel.set_badge(badge(item).into());
        panel.set_kind(file_kind(item));
        panel.set_is_folder(item.is_folder);
        if item.is_folder {
            let bucket = self.settings().active_profile().display_name();
            panel.set_groups(shown_groups(folder_groups(item, &bucket)));
            self.show_preview_notice(
                PreviewState::Folder,
                "Folders have no preview",
                "On R2 a folder is the common start of object names.",
            );
            return;
        }
        let connection = match self.connection() {
            Ok(connection) => connection,
            Err(error) => {
                self.show_inspector_error(&error);
                return;
            }
        };
        let url = connection.public_url(&item.key).unwrap_or_default();
        panel.set_public_url(url.into());
        self.show_preview_notice(PreviewState::Loading, "Fetching preview…", "");
        let cancel = CancellationToken::new();
        *self.inspector.request.borrow_mut() = cancel.clone();
        let app = self.clone();
        let item = item.clone();
        self.spawn(async move {
            let (reading, key, running) = (connection.clone(), item.key.clone(), cancel.clone());
            let details = app
                .run(async move { reading.details(&key, &running).await })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let details = match details {
                Ok(details) => details,
                Err(error) => {
                    app.show_inspector_error(&error);
                    return;
                }
            };
            let (size, content_type) = (details.size, details.content_type.clone());
            *app.inspector.details.borrow_mut() = details;
            app.push_details(&item);
            let (key, running) = (item.key.clone(), cancel.clone());
            let preview = app
                .run(async move {
                    connection
                        .preview(&key, size, &content_type, &running)
                        .await
                })
                .await;
            if !cancel.is_cancelled() {
                app.show_preview(&item, preview, cancel).await;
            }
        });
    }

    fn show_inspector_error(&self, error: &Error) {
        let explanation = error.explain();
        self.log.warning("Inspector.Load", &explanation.headline);
        if let Some(window) = self.window() {
            let panel = window.global::<Inspector>();
            panel.set_error(explanation.to_string().into());
        }
        self.show_preview_notice(PreviewState::Error, "Preview failed", &explanation.headline);
    }

    fn show_preview_notice(&self, state: PreviewState, title: &str, text: &str) {
        if let Some(window) = self.window() {
            let panel = window.global::<Inspector>();
            panel.set_preview(state);
            panel.set_preview_title(title.into());
            panel.set_preview_text(text.into());
        }
    }

    async fn show_preview(
        self: &Rc<Self>,
        item: &Item,
        preview: Result<Preview, Error>,
        cancel: CancellationToken,
    ) {
        let (kind, bytes) = match preview {
            Err(error) => {
                self.log.warning("Preview.Load", &error.explain().headline);
                let headline = error.explain().headline;
                self.show_preview_notice(PreviewState::Error, "Preview failed", &headline);
                return;
            }
            Ok(Preview::None(reason)) => {
                self.show_preview_notice(PreviewState::None, "No preview", reason);
                return;
            }
            Ok(Preview::Text {
                text,
                truncated,
                note,
                ..
            }) => {
                self.show_text(text, truncated, note);
                return;
            }
            Ok(Preview::Image(bytes)) => (Kind::Image, bytes),
            Ok(Preview::Pdf(bytes)) => (Kind::Pdf, bytes),
        };
        let result = self.run(decode(kind, bytes, cancel.clone())).await;
        // It may also have been cancelled just after the work was done.
        let Some(result) = result.filter(|_| !cancel.is_cancelled()) else {
            return;
        };
        match result {
            Ok((picture, worker)) => {
                if picture.pages > 1 {
                    *self.inspector.document.borrow_mut() = Some(worker);
                }
                if let Some(window) = self.window() {
                    let panel = window.global::<Inspector>();
                    panel.set_can_open(is_document(&item.name));
                    panel.set_is_document(kind == Kind::Pdf);
                }
                self.show_picture(picture, 0);
                self.push_details(item);
            }
            Err(problem) => {
                let (title, text) = problem_text(kind, problem);
                self.show_preview_notice(PreviewState::None, title, text);
            }
        }
    }

    fn show_text(&self, text: String, truncated: bool, note: Option<&str>) {
        let Some(window) = self.window() else {
            return;
        };
        let panel = window.global::<Inspector>();
        if text.is_empty() {
            self.show_preview_notice(PreviewState::None, "This object is empty", "");
            return;
        }
        let (lines, columns) = lines(&text);
        panel.set_lines(model(lines));
        panel.set_text_columns(columns as i32);
        panel.set_truncated(truncated);
        panel.set_note(note.unwrap_or_default().into());
        panel.set_preview(PreviewState::Text);
        *self.inspector.text.borrow_mut() = text;
    }

    fn show_picture(&self, mut picture: Picture, page: u32) {
        let Some(window) = self.window() else {
            return;
        };
        let panel = window.global::<Inspector>();
        let pixels = std::mem::take(&mut picture.rgba);
        let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
            &pixels,
            picture.width,
            picture.height,
        );
        panel.set_image(Image::from_rgba8(buffer));
        panel.set_image_width(picture.full_width as f32);
        panel.set_image_height(picture.full_height as f32);
        panel.set_page(page as i32);
        panel.set_pages(picture.pages as i32);
        panel.set_preview(PreviewState::Image);
        *self.inspector.picture.borrow_mut() = picture;
    }

    fn turn_pdf_page(self: &Rc<Self>, by: i32) {
        let Some(window) = self.window() else {
            return;
        };
        let panel = window.global::<Inspector>();
        let page = panel.get_page() + by;
        if !(0..panel.get_pages()).contains(&page) {
            return;
        }
        // The process is away while it renders another page.
        let Some(mut worker) = self.inspector.document.take() else {
            return;
        };
        panel.set_page_loading(true);
        let cancel = self.inspector.request.borrow().clone();
        let app = self.clone();
        self.spawn(async move {
            let running = cancel.clone();
            let result = app
                .run(async move {
                    tokio::select! {
                        () = running.cancelled() => None,
                        result = worker.page(page as u32) => Some((result, worker)),
                    }
                })
                .await;
            let Some((result, worker)) = result.filter(|_| !cancel.is_cancelled()) else {
                return;
            };
            if let Some(window) = app.window() {
                window.global::<Inspector>().set_page_loading(false);
            }
            match result {
                Ok(picture) => {
                    *app.inspector.document.borrow_mut() = Some(worker);
                    app.show_picture(picture, page as u32);
                }
                Err(problem) => {
                    let (title, text) = problem_text(Kind::Pdf, problem);
                    app.show_preview_notice(PreviewState::None, title, text);
                }
            }
        });
    }

    /// Whether people can open objects of this bucket without a temporary link, as far as the settings say.
    fn has_public_url(&self) -> bool {
        let settings = self.settings();
        !settings.active_profile().public_base_url.trim().is_empty()
    }

    fn push_details(&self, item: &Item) {
        if let Some(window) = self.window() {
            let panel = window.global::<Inspector>();
            let details = self.inspector.details.borrow();
            let picture = self.inspector.picture.borrow();
            panel.set_groups(shown_groups(object_groups(
                item,
                &details,
                &picture,
                self.has_public_url(),
            )));
            panel.set_metadata(shown_groups(metadata_groups(&details, &picture)));
        }
    }

    fn copy_metadata(self: &Rc<Self>) {
        let [item] = &*self.selected_items() else {
            return;
        };
        let mut groups = Vec::new();
        if !item.is_folder {
            let details = self.inspector.details.borrow();
            let picture = self.inspector.picture.borrow();
            groups = object_groups(item, &details, &picture, self.has_public_url());
            groups.extend(metadata_groups(&details, &picture));
        }
        if !groups.is_empty() {
            self.copy_text(&groups_text(&groups), "Metadata copied");
        }
    }

    /// Opens a copy of the shown picture or PDF in the program the user has for it.
    fn open_preview(self: &Rc<Self>) {
        let [item] = &*self.selected_items() else {
            return;
        };
        let Ok(connection) = self.connection() else {
            return;
        };
        let entry = Entry {
            key: item.key.clone(),
            size: self.inspector.details.borrow().size,
            modified: item.modified,
            etag: item.etag.clone(),
            relative: item.name.clone(),
        };
        let mut version = DefaultHasher::new();
        (connection.bucket(), &item.key, &item.etag).hash(&mut version);
        let cache = self.paths.preview_cache_dir();
        let folder = cache.join(format!("{:016x}", version.finish()));
        let name = bulk::safe_segments(&item.name).pop().unwrap_or_default();
        let path = folder.join(name);
        let app = self.clone();
        self.spawn(async move {
            let (target, size) = (path.clone(), entry.size);
            let is_there = app
                .run_blocking(move || {
                    limit_cache(&cache, &folder, CACHE_SIZE);
                    let _ = fs::create_dir_all(&folder);
                    target.metadata().is_ok_and(|file| file.len() == size)
                })
                .await;
            if !is_there {
                let target = path.clone();
                let never = CancellationToken::new();
                let result = app
                    .run(async move {
                        connection
                            .download_file(&entry, &target, Arc::new(|_| {}), &never)
                            .await
                    })
                    .await;
                if let Err(error) = result {
                    app.show_error(error.explain().to_string());
                    return;
                }
            }
            if !app.run_blocking(move || shell::open_document(&path)).await {
                app.show_error("Windows has no program that can open this file.");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, time::Duration};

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

    fn value(groups: &[Group], label: &str) -> Option<String> {
        let mut facts = groups.iter().flat_map(|(_, facts)| facts);
        Some(facts.find(|fact| fact.label == label)?.value.clone())
    }

    #[test]
    fn an_image_is_described_with_what_was_found_in_it() {
        let details = Details {
            size: 62_668,
            etag: "abc".to_owned(),
            content_type: "image/png".to_owned(),
            custom: BTreeMap::from([("source".to_owned(), "camera".to_owned())]),
            ..Details::default()
        };
        let item = item("icon.png", 62_668);
        let empty = Picture::default();
        let groups = object_groups(&item, &details, &empty, true);
        assert_eq!(value(&groups, "Kind").unwrap(), "PNG image");
        assert_eq!(value(&groups, "Size").unwrap(), "61.2 KB (62,668 bytes)");
        assert_eq!(value(&groups, "Dimensions"), None);
        assert_eq!(value(&groups, "Storage class").unwrap(), "Standard");
        let visibility = value(&groups, "Visibility").unwrap();
        assert_eq!(visibility, "Public URL configured");

        let picture = Picture {
            full_width: 512,
            full_height: 256,
            pages: 1,
            facts: vec![("Color".to_owned(), "RGBA".to_owned())],
            ..Picture::default()
        };
        let groups = object_groups(&item, &details, &picture, false);
        assert_eq!(value(&groups, "Kind").unwrap(), "PNG image · RGBA");
        assert_eq!(value(&groups, "Dimensions").unwrap(), "512 × 256 px");
        assert_eq!(value(&groups, "Visibility").unwrap(), "No public URL");

        let titles = |picture| {
            let groups = metadata_groups(&details, picture);
            groups
                .into_iter()
                .map(|(title, _)| title)
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(&empty), ["STANDARD HEADERS", "CUSTOM METADATA"]);
        assert_eq!(titles(&picture).len(), 3);
        let text = groups_text(&metadata_groups(&details, &empty));
        assert_eq!(
            text,
            "Content type: image/png\r\nContent length: 62,668\r\nsource: camera"
        );
    }

    #[test]
    fn copies_of_objects_do_not_stay() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("cache");
        let copy = |name: &str, size: usize| {
            let folder = cache.join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("object.png"), vec![0; size]).unwrap();
            // The time of a folder tells which one is older.
            std::thread::sleep(Duration::from_millis(30));
            folder
        };
        let (old, middle, new) = (copy("c", 50), copy("b", 50), copy("a", 50));
        limit_cache(&cache, &new, 100);
        assert!(old.exists() && middle.exists() && new.exists());
        limit_cache(&cache, &new, 60);
        assert!(!old.exists() && middle.exists() && new.exists());

        let start = SystemTime::now();
        std::thread::sleep(Duration::from_millis(30));
        let opened = copy("d", 1);
        clean_cache(&cache, start);
        assert!(!middle.exists() && !new.exists() && opened.exists());
        remove_cache(&cache);
        assert!(!cache.exists());
    }

    #[test]
    fn a_line_that_was_cut_says_so() {
        let text = format!("short\n{}\n{}", "x".repeat(LONGEST_LINE), "y".repeat(3000));
        let (lines, _) = lines(&text);
        assert_eq!(lines[0], "short");
        assert!(lines[1].ends_with('x'));
        assert!(lines[2].ends_with("y…") && lines[2].chars().count() == LONGEST_LINE + 1);
    }

    #[test]
    fn a_pdf_has_pages_instead_of_pixels() {
        let details = Details {
            content_type: "application/pdf".to_owned(),
            ..Details::default()
        };
        let picture = Picture {
            pages: 12,
            ..Picture::default()
        };
        let groups = object_groups(&item("a.pdf", 1), &details, &picture, false);
        assert_eq!(value(&groups, "Pages").unwrap(), "12");
        assert_eq!(
            value(&groups, "Kind").unwrap(),
            "PDF document · application/pdf"
        );
    }

    #[test]
    fn badges_are_short() {
        assert_eq!(badge(&item("a.tar.gz", 0)), "GZ");
        assert_eq!(badge(&item("a.torrent", 0)), "");
        assert_eq!(badge(&item("a.png/", 0)), "");
        assert_eq!(badge(&item("README", 0)), "");
    }

    #[test]
    fn types_are_counted_with_the_largest_first() {
        let types = count_types(&[
            item("a.txt", 10),
            item("b.png", 2048),
            item("c.log", 20),
            item("d/", 0),
        ]);
        let text: Vec<String> = types
            .iter()
            .map(|kind| format!("{} {} {}", kind.name, kind.count, kind.size))
            .collect();
        assert_eq!(
            text,
            [
                "Image 1 object 2.00 KB",
                "Text 2 objects 30 B",
                "Folder 1 folder —"
            ]
        );
    }

    #[test]
    fn a_shrunken_picture_is_smooth() {
        // Black and white columns become grey.
        let pixels: Vec<u8> = (0..100 * 100)
            .flat_map(|index| {
                if index % 2 == 0 {
                    [0, 0, 0, 255]
                } else {
                    [255; 4]
                }
            })
            .collect();
        let picture = Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&pixels, 100, 100));
        let small = shrink(picture.clone(), 25.0, 25.0).to_rgba8().unwrap();
        assert_eq!((small.width(), small.height()), (25, 25));
        assert!(
            small
                .as_slice()
                .iter()
                .all(|pixel| (90..165).contains(&pixel.r))
        );
        assert_eq!(shrink(picture, 200.0, 200.0).size().width, 100);
    }

    #[test]
    fn zoom_moves_in_steps_from_any_size() {
        assert_eq!(next_zoom(0.37, true), 0.5);
        assert_eq!(next_zoom(0.37, false), 0.25);
        assert_eq!(next_zoom(1.0, true), 1.5);
        assert_eq!(next_zoom(4.0, true), 4.0);
        assert_eq!(next_zoom(0.25, false), 0.25);
        // A large picture that fits is smaller than the smallest step.
        assert_eq!(next_zoom(0.1, false), 0.1);
    }

    #[test]
    fn text_becomes_lines_of_a_limited_length() {
        let (shown, columns) = lines("a\tb\r\n報告\n");
        assert_eq!(shown, ["a    b", "報告"]);
        assert_eq!(columns, 6);
        let (shown, columns) = lines(&"x".repeat(5000));
        assert_eq!(shown[0].chars().count(), LONGEST_LINE + 1);
        assert_eq!(columns, LONGEST_LINE + 2);
    }

    #[test]
    fn numbers_have_groups_of_three() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }
}
