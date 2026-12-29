//! The Files page and the inspector.

use slint::platform::{Key, PointerEventButton, WindowEvent};
use uploader_core::browser::Item;
use uploader_r2::download::Existing;

use super::*;
use crate::{FileRow, Files, Inspector, PreviewState};

const FOLDER: &str = "releases/1.7.5/";

impl SelfTest {
    fn file_rows(&self) -> Vec<FileRow> {
        self.window().global::<Files>().get_rows().iter().collect()
    }

    fn has_key(&self, key: &str) -> bool {
        self.file_rows().iter().any(|row| row.key == key)
    }

    fn index_of(&self, name: &str) -> i32 {
        let key = format!("{FOLDER}{name}");
        let index = self.file_rows().iter().position(|row| row.key == key);
        index.unwrap_or_else(|| panic!("{key} is not in the list")) as i32
    }

    fn selected_keys(&self) -> Vec<String> {
        let selected = self.app.selected_items();
        selected.into_iter().map(|item| item.key).collect()
    }

    fn press_with(&self, with: Key, key: impl Into<slint::SharedString>) {
        let window = self.window();
        let text = slint::SharedString::from(with);
        let press = WindowEvent::KeyPressed { text: text.clone() };
        window.window().dispatch_event(press);
        self.press(key);
        window
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }

    fn mouse(&self, x: f32, y: f32, button: PointerEventButton, times: usize) {
        let window = self.window();
        let position = slint::LogicalPosition::new(x, y);
        window
            .window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        for _ in 0..times {
            window
                .window()
                .dispatch_event(WindowEvent::PointerPressed { position, button });
            window
                .window()
                .dispatch_event(WindowEvent::PointerReleased { position, button });
        }
    }

    async fn open(&self, prefix: &str) {
        self.window().global::<Files>().invoke_go_to(prefix.into());
        self.until(&format!("the folder '{prefix}' is listed"), || {
            let window = self.window();
            let page = window.global::<Files>();
            !page.get_loading() && page.get_crumbs().iter().last().unwrap().prefix == prefix
        })
        .await;
    }

    async fn select(&self, name: &str) {
        let index = self.index_of(name);
        let window = self.window();
        window.global::<Files>().invoke_click(index, false, false);
    }

    async fn until_preview(&self, name: &str, state: PreviewState) {
        self.select(name).await;
        self.until(&format!("{name} has the preview {state:?}"), || {
            let window = self.window();
            let panel = window.global::<Inspector>();
            panel.get_subtitle() == format!("{FOLDER}{name}") && panel.get_preview() == state
        })
        .await;
    }

    pub async fn files_page(&self) {
        let window = self.window();
        let page = window.global::<Files>();
        let panel = window.global::<Inspector>();
        self.until("the bucket is listed", || self.has_key("releases/"))
            .await;
        // What the test of the Upload page left would count as memory of the app.
        for key in self.server.keys() {
            if key.starts_with("assets/") {
                self.server.put(&key, "");
            }
        }
        let before = self.memory("with a list").await;
        self.shot("files-nothing-selected").await;
        self.open(FOLDER).await;
        page.invoke_toggle_inspector();
        self.shot("files-list").await;

        self.keyboard().await;
        page.invoke_toggle_inspector();
        self.previews(&panel, before).await;
        self.several(&page).await;
        self.empty_lists(&page).await;
        self.names(&page).await;
        self.deleting(&page).await;
        self.downloading(&page).await;
        self.sizes_and_window().await;
        self.other_places(&page).await;
    }

    /// Private memory in megabytes. Other pages were used before, so only the growth says something.
    async fn memory(&self, state: &str) -> f64 {
        pause(3000).await;
        let megabytes = uploader_platform::memory::private_bytes() as f64 / (1024.0 * 1024.0);
        self.say(&format!("Private memory {state}: {megabytes:.1} MB"));
        megabytes
    }

    async fn keyboard(&self) {
        let first = self.file_rows()[0].key.to_string();
        self.press(Key::DownArrow);
        assert_eq!(self.selected_keys(), [first]);
        self.press(Key::DownArrow);
        self.press_with(Key::Shift, Key::DownArrow);
        assert_eq!(self.selected_keys().len(), 2);
        self.press_with(Key::Control, Key::Home);
        self.press(" ");
        assert_eq!(self.selected_keys().len(), 3);
        self.shot("files-keyboard").await;
        self.press_with(Key::Control, "a");
        assert_eq!(self.selected_keys().len(), self.file_rows().len());
        self.press(Key::Escape);
        assert!(self.selected_keys().is_empty());
        self.press_with(Key::Control, "f");
        for letter in ["l", "i", "n", "u", "x"] {
            self.press(letter);
        }
        self.until("the filter was typed", || self.file_rows().len() == 2)
            .await;
        self.press(Key::Escape);
        self.until("Escape clears the filter", || self.file_rows().len() > 2)
            .await;
        self.press(Key::Home);
        self.press(Key::Return);
        self.until("Enter opens a folder", || {
            self.has_key("releases/1.7.5/linux/notes.txt")
        })
        .await;
        self.press(Key::Backspace);
        self.until("Backspace goes up and selects the folder", || {
            self.selected_keys() == ["releases/1.7.5/linux/"]
        })
        .await;
    }

    async fn previews(&self, panel: &Inspector<'_>, before: f64) {
        self.until_preview("installer-banner.png", PreviewState::Image)
            .await;
        assert_eq!((panel.get_image_width(), panel.get_pages()), (1600.0, 1));
        self.until_preview("launcher-icon.png", PreviewState::Image)
            .await;
        self.shot("inspector-image").await;
        self.check_names("the Files page with an image");
        self.tab(20).await;
        // A click on a row, or below the last one, returns the keyboard to the list.
        self.mouse(300.0, 600.0, PointerEventButton::Left, 1);
        self.select("launcher-icon.png").await;
        panel.set_zoom(panel.invoke_next_zoom(1.0, true));
        self.shot("inspector-image-zoomed").await;
        for (tab, name) in [(1, "metadata"), (2, "sharing")] {
            panel.set_tab(tab);
            panel.invoke_set_tab(tab);
            self.shot(&format!("inspector-{name}")).await;
            self.check_names(&format!("the {name} of an object"));
        }
        panel.set_tab(0);
        panel.invoke_set_tab(0);
        self.until_preview("release-notes.md", PreviewState::Text)
            .await;
        self.shot("inspector-text").await;
        self.until_preview("manifest.json", PreviewState::Text)
            .await;
        assert!(panel.get_lines().row_count() > 5, "JSON is formatted");
        self.until_preview("damaged.png", PreviewState::None).await;
        self.shot("inspector-damaged").await;
        self.until_preview("app-1.7.5-win-x64.zip", PreviewState::None)
            .await;
        self.shot("inspector-no-preview").await;
        self.select("linux/").await;
        self.until("a folder is shown", || panel.get_is_folder())
            .await;
        self.shot("inspector-folder").await;
        self.memory("with previews").await;
        self.pdf(panel).await;
        let after = self.memory("after previews were closed").await;
        assert!(after < before + 15.0, "previews leave memory behind");
        self.window().global::<Files>().invoke_toggle_inspector();
    }

    /// Windows renders PDF files. Everywhere else, and in Wine, this shows what a failure looks like.
    async fn pdf(&self, panel: &Inspector<'_>) {
        self.select("user-guide.pdf").await;
        self.until("the PDF was tried", || {
            panel.get_subtitle().ends_with("user-guide.pdf")
                && panel.get_preview() != PreviewState::Loading
        })
        .await;
        self.shot("inspector-pdf").await;
        if panel.get_preview() == PreviewState::Image {
            assert_eq!((panel.get_page(), panel.get_pages()), (0, 3));
            panel.invoke_turn_page(1);
            self.until("the second page is shown", || panel.get_page() == 1)
                .await;
            self.shot("inspector-pdf-page").await;
        } else {
            self.say("There is no PDF renderer on this system.");
        }
        // Closes the preview.
        self.window().global::<Files>().invoke_toggle_inspector();
    }

    async fn several(&self, page: &Files<'_>) {
        page.invoke_click(self.index_of("app-1.7.5-win-x64.zip"), false, false);
        page.invoke_click(self.index_of("launcher-icon.png"), false, true);
        page.invoke_click(self.index_of("linux/"), true, false);
        self.until("the inspector counts the selection", || {
            let window = self.window();
            window.global::<Inspector>().get_selected() == page.get_selected()
        })
        .await;
        self.shot("files-several").await;
        self.check_names("the Files page with several objects");
        page.invoke_set_grid(true);
        self.shot("files-grid").await;
        self.press(Key::Home);
        self.press(Key::RightArrow);
        assert_eq!(page.get_cursor(), 1);
        page.invoke_set_grid(false);

        // The rows begin below the header, the pages, the toolbar and the column names.
        pause(200).await;
        let y = 52.0 + 38.0 + 1.0 + 45.0 + 1.0 + 31.0 + 15.0;
        self.mouse(300.0, y + 60.0, PointerEventButton::Left, 1);
        assert_eq!(page.get_cursor(), 2);
        // A native menu would wait for the user.
        if !cfg!(windows) {
            self.mouse(300.0, y + 120.0, PointerEventButton::Right, 1);
            assert_eq!(self.selected_keys().len(), 1);
            assert_eq!(page.get_cursor(), 4);
            self.shot("files-menu").await;
            self.press(Key::Escape);
        }
        self.mouse(300.0, y, PointerEventButton::Left, 2);
        self.until("a double click opens a folder", || {
            page.get_items() == "2 items"
        })
        .await;
        page.invoke_back();
        self.until("Back returns", || self.has_key("releases/1.7.5/linux/"))
            .await;
    }

    async fn empty_lists(&self, page: &Files<'_>) {
        page.set_filter("nothing like this".into());
        page.invoke_set_filter("nothing like this".into());
        self.shot("files-no-match").await;
        page.invoke_escape();
        assert_eq!(page.get_filter(), "");
        self.open("empty-folder/").await;
        self.shot("files-empty").await;
        self.tab(3).await;
        // A click on a row, or below the last one, returns the keyboard to the list.
        self.mouse(300.0, 600.0, PointerEventButton::Left, 1);
        self.open("many/").await;
        assert_eq!(page.get_items(), "250 items");
        page.invoke_next_page();
        self.until("the second page is listed", || {
            self.has_key("many/file-0250.log")
        })
        .await;
        page.invoke_next_page();
        self.until("the last page is listed", || {
            page.get_items() == "100 items" && !page.get_has_next()
        })
        .await;
        self.shot("files-last-page").await;
        page.invoke_previous_page();
        self.until("the second page is listed again", || {
            self.has_key("many/file-0250.log")
        })
        .await;
        self.open(FOLDER).await;
    }

    async fn names(&self, page: &Files<'_>) {
        self.select("checksums.sha256").await;
        page.invoke_rename();
        self.until("a new name is asked for", || {
            self.dialog_is("Rename object")
        })
        .await;
        self.shot("dialog-rename").await;
        self.answer(0, "manifest.json", false);
        self.until("a name that is taken is refused", || {
            let window = self.window();
            let error = window.global::<crate::Dialogs>().get_error();
            self.dialog_is("Rename object") && error.contains("already exists")
        })
        .await;
        self.shot("dialog-rename-taken").await;
        self.answer(0, "checksums-renamed.sha256", false);
        self.until("the object has its new name and is selected", || {
            self.selected_keys() == ["releases/1.7.5/checksums-renamed.sha256"]
        })
        .await;
        assert!(
            self.server
                .object("releases/1.7.5/checksums.sha256")
                .is_none()
        );

        page.invoke_move_to();
        self.until("a folder is asked for", || self.dialog_is("Move to"))
            .await;
        self.shot("dialog-move").await;
        self.answer(0, "moved", false);
        self.until("the object was moved", || {
            self.server
                .object("moved/checksums-renamed.sha256")
                .is_some()
                && !self.has_key("releases/1.7.5/checksums-renamed.sha256")
        })
        .await;

        page.invoke_new_folder();
        self.until("a folder name is asked for", || {
            self.dialog_is("New folder")
        })
        .await;
        self.shot("dialog-new-folder").await;
        self.answer(0, "new folder", false);
        self.until("the folder was created", || {
            self.selected_keys() == ["releases/1.7.5/new folder/"]
        })
        .await;

        self.select("launcher-icon.png").await;
        page.invoke_temporary_link();
        self.until("a temporary link was made", || {
            self.dialog_is("Temporary link created")
        })
        .await;
        self.shot("dialog-temporary-link").await;
        self.answer(0, "", false);
        pause(200).await;
        assert!(self.dialog_is("Temporary link created"));
        self.answer(-1, "", false);
        self.until("the link stayed until it was closed", || {
            self.app.dialog_title().is_none()
        })
        .await;
    }

    async fn deleting(&self, page: &Files<'_>) {
        let slow = Fault::Delay { milliseconds: 5000 };
        self.server.set_rules([Rule::new("ListObjectsV2", slow)]);
        self.select("symbols/").await;
        page.invoke_delete();
        self.until("the objects are being counted", || page.get_has_job())
            .await;
        self.shot("files-counting").await;
        self.check_names("the Files page during a job");
        page.invoke_cancel_job();
        self.until("the counting was stopped", || !page.get_has_job())
            .await;
        assert!(self.app.dialog_title().is_none());
        self.server.set_rules([]);
        self.app
            .change_settings(|settings| settings.confirm_deletes = false);
        self.select("damaged.png").await;
        self.press(Key::Delete);
        self.until("nothing is asked if the settings say so", || {
            self.server.object("releases/1.7.5/damaged.png").is_none()
                && !page.get_loading()
                && !self.has_key("releases/1.7.5/damaged.png")
        })
        .await;
        self.app
            .change_settings(|settings| settings.confirm_deletes = true);

        let denied = Fault::Error {
            status: 403,
            code: "AccessDenied".to_owned(),
        };
        page.invoke_click(self.index_of("symbols/"), false, false);
        page.invoke_click(self.index_of("windows/"), false, true);
        page.invoke_delete();
        self.until("the question has the true number", || {
            self.dialog_is("Delete 4 objects?")
        })
        .await;
        self.shot("dialog-delete").await;
        self.server
            .set_rules([Rule::new("DeleteObjects", denied).times(1)]);
        self.answer(0, "", false);
        self.until("objects that could not be deleted are listed", || {
            self.dialog_is("Some objects could not be deleted")
        })
        .await;
        self.shot("dialog-delete-failed").await;
        self.answer(0, "", false);
        self.server.set_rules([]);
        self.until("the list was loaded again", || {
            !page.get_loading() && self.has_key("releases/1.7.5/symbols/")
        })
        .await;
        page.invoke_click(self.index_of("symbols/"), false, false);
        page.invoke_delete();
        self.until("the smaller question appears", || {
            self.dialog_is("Delete 2 objects?")
        })
        .await;
        self.answer(0, "", false);
        self.until("the folder is gone", || {
            !page.get_loading() && !self.has_key("releases/1.7.5/symbols/")
        })
        .await;
        assert!(
            self.server
                .object("releases/1.7.5/symbols/notes.txt")
                .is_none()
        );
        assert!(
            self.server
                .object("releases/1.7.5/windows/notes.txt")
                .is_some()
        );
    }

    async fn downloading(&self, page: &Files<'_>) {
        let old = self.file("downloads/manifest.json", 10);
        let folder = old.parent().unwrap().to_owned();
        page.invoke_click(self.index_of("linux/"), false, false);
        page.invoke_click(self.index_of("manifest.json"), true, false);
        page.invoke_click(self.index_of("app-1.7.5-win-x64.zip"), true, false);
        let selection = self.app.selected_items();
        self.server.set_faults(Faults {
            bytes_per_second: 2 << 20,
            rules: Vec::new(),
        });
        self.download(selection.clone(), folder.clone());
        self.until("the question about the existing file appears", || {
            self.dialog_is("This file already exists")
        })
        .await;
        self.shot("dialog-file-exists").await;
        self.answer(0, "", true);
        self.until("a part is downloaded", || {
            page.get_has_job() && page.get_job_fraction() > 0.3
        })
        .await;
        self.shot("files-downloading").await;
        self.until("the download is done", || !page.get_has_job())
            .await;
        assert_eq!(fs::read(&old).unwrap().len(), 10);
        let manifest = selection.iter().find(|item| item.name == "manifest.json");
        let (app, target) = (self.app.clone(), old.clone());
        app.download_one(manifest.unwrap().clone(), target).await;
        assert!(
            fs::read(&old).unwrap().len() > 100,
            "this replaces the file"
        );
        assert!(folder.join("manifest (1).json").exists());
        assert!(folder.join("linux").join("notes.txt").exists());
        self.shot("files-downloaded").await;

        self.download(selection, folder.join("second"));
        self.until("another download runs", || {
            page.get_has_job()
                && page.get_job_title() == "Downloading…"
                && page.get_job_fraction() > 0.4
        })
        .await;
        page.invoke_cancel_job();
        self.until("the download was stopped", || !page.get_has_job())
            .await;
        let left = fs::read_dir(folder.join("second")).unwrap();
        let is_partial = |name: std::ffi::OsString| name.to_string_lossy().ends_with(".r2partial");
        assert!(!left.flatten().any(|file| is_partial(file.file_name())));
        self.server.set_faults(Faults::default());
    }

    fn download(&self, selection: Vec<Item>, folder: PathBuf) {
        let app = self.app.clone();
        self.app.spawn(async move {
            app.download_to(selection, folder, Existing::Ask).await;
        });
    }

    async fn sizes_and_window(&self) {
        self.until_preview("installer-banner.png", PreviewState::Image)
            .await;
        let window = self.window();
        window
            .window()
            .set_size(slint::LogicalSize::new(900.0, 560.0));
        self.shot("files-smallest-window").await;
        window
            .window()
            .set_size(slint::LogicalSize::new(1180.0, 760.0));
        drop(window);
        self.app.hide_window();
        pause(300).await;
        self.app.show_window();
        self.until("a reopened window shows the preview again", || {
            let window = self.window();
            window.global::<Inspector>().get_preview() == PreviewState::Image
                && self.selected_keys() == ["releases/1.7.5/installer-banner.png"]
        })
        .await;
    }

    async fn other_places(&self, _: &Files<'_>) {
        let window = self.window();
        let page = window.global::<Files>();
        let shell = window.global::<Shell>();
        let profile = |index: usize| self.app.settings().bucket_profiles[index].id.clone();
        self.app.select_profile(&profile(1));
        self.until("a bucket that does not exist is explained", || {
            page.get_notice_retry() && shell.get_connection_text() != "Checking…"
        })
        .await;
        self.shot("files-failed").await;
        self.app.select_profile(&profile(0));
        self.until("the first bucket opens at the top", || {
            self.has_key("releases/") && shell.get_connection_text() == "Connected"
        })
        .await;
    }
}
