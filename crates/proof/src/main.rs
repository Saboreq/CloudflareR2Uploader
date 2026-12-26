//! Disposable proof app: does Slint handle Explorer drops, and is it as light as the WPF app?

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod drop_target;
mod file_drop;
mod fonts;
mod net;
#[cfg(windows)]
mod pdf;
mod rows;

use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Duration};

use slint::{
    CloseRequestResponse, ComponentHandle, Model, ModelRc, PlatformError, Timer, VecModel,
    winit_030::WinitWindowAccessor,
};

use file_drop::DropSignal;

slint::include_modules!();

const ROW_COUNT: usize = 1000;

/// The tray keeps the app alive, so the window exists only while it is open.
struct App {
    window: RefCell<Option<MainWindow>>,
    rows: Rc<VecModel<RowData>>,
    /// Number of the newest PDF preview, so that a slower, older one cannot replace it.
    #[cfg(windows)]
    latest_preview: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl App {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            window: RefCell::new(None),
            rows: Rc::new(VecModel::from(rows::sample_rows(ROW_COUNT))),
            #[cfg(windows)]
            latest_preview: Default::default(),
        })
    }

    /// Opens a new window, or brings the open one to the front.
    fn show_window(self: &Rc<Self>) {
        if let Some(window) = &*self.window.borrow() {
            window.window().with_winit_window(|w| {
                w.set_minimized(false);
                w.focus_window();
            });
            return;
        }
        match self.create_window() {
            Ok(window) => *self.window.borrow_mut() = Some(window),
            Err(error) => eprintln!("The window could not be opened: {error}"),
        }
    }

    fn create_window(self: &Rc<Self>) -> Result<MainWindow, PlatformError> {
        let window = MainWindow::new()?;
        window.set_rows(ModelRc::from(self.rows.clone()));
        window.set_status(format!("{} rows", self.rows.row_count()).into());

        let app = Rc::downgrade(self);
        window.window().on_close_requested(move || {
            // The window must not be destroyed while it is still handling its own event.
            let app = app.clone();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(app) = app.upgrade() {
                    app.close_to_tray();
                }
            });
            CloseRequestResponse::HideWindow
        });

        let weak = window.as_weak();
        let app = Rc::downgrade(self);
        file_drop::install(
            window.window(),
            {
                let weak = weak.clone();
                move |signal| {
                    if let Some(window) = weak.upgrade() {
                        window.set_drag_over(signal == DropSignal::DragEntered);
                    }
                }
            },
            move |batch| {
                if let Some(app) = app.upgrade() {
                    app.add_batch(batch, &weak);
                }
            },
        );

        window.show()?;
        Ok(window)
    }

    /// Adds the dropped items above the existing rows, in the order they were dropped.
    fn add_batch(&self, batch: Vec<PathBuf>, window: &slint::Weak<MainWindow>) {
        for (index, path) in batch.iter().enumerate() {
            self.rows.insert(index, rows::row_for_path(path));
        }
        if let Some(window) = window.upgrade() {
            window.set_status(format!("Dropped {} items", batch.len()).into());
        }
        #[cfg(windows)]
        if let [path] = batch.as_slice()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        {
            self.preview_pdf(path.clone(), window.clone());
        }
    }

    /// Shows the first page of a PDF once a worker thread has rendered it.
    #[cfg(windows)]
    fn preview_pdf(&self, path: PathBuf, window: slint::Weak<MainWindow>) {
        use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
        use std::sync::atomic::Ordering;

        let latest = self.latest_preview.clone();
        let request = latest.fetch_add(1, Ordering::Relaxed) + 1;
        std::thread::spawn(move || {
            let result = pdf::render_page(&path, 0, 360);
            let _ = slint::invoke_from_event_loop(move || {
                // The window may have been closed, or another PDF dropped, in the meantime.
                let Some(window) = window.upgrade() else {
                    return;
                };
                if latest.load(Ordering::Relaxed) != request {
                    return;
                }
                match result {
                    Ok(page) => {
                        let pixels = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                            &page.rgba,
                            page.width,
                            page.height,
                        );
                        window.set_preview(Image::from_rgba8(pixels));
                        window.set_status(
                            format!("Dropped 1 items, showing page 1 of {}", page.page_count)
                                .into(),
                        );
                    }
                    Err(error) => {
                        window.set_preview(Image::default());
                        window.set_status(error.to_string().into());
                    }
                }
            });
        });
    }

    /// Destroys the window with its preview image. Only the rows are kept.
    fn close_to_tray(&self) {
        let window = self.window.take();
        if let Some(window) = window
            && let Err(error) = window.hide()
        {
            eprintln!("The window could not be hidden: {error}");
        }
    }
}

fn main() -> Result<(), PlatformError> {
    net::warm_up();
    let app = App::new();

    let tray = ProofTray::new()?;
    tray.on_open({
        let app = app.clone();
        move || app.show_window()
    });
    tray.on_exit(|| {
        // This fails only if the event loop has already ended.
        let _ = slint::quit_event_loop();
    });
    tray.show()?;

    fonts::prefer_installed(&mut slint::fontique_012::shared_collection());
    app.show_window();
    slint::run_event_loop_until_quit()
}
