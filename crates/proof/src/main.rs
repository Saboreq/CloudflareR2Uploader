//! Disposable proof app: does Slint handle Explorer drops, and is it as light as the WPF app?

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod rows;

use std::{cell::RefCell, rc::Rc, time::Duration};

use slint::{
    CloseRequestResponse, ComponentHandle, ModelRc, PlatformError, Timer, VecModel,
    winit_030::WinitWindowAccessor,
};

slint::include_modules!();

const ROW_COUNT: usize = 1000;

/// The tray keeps the app alive, so the window exists only while it is open.
struct App {
    window: RefCell<Option<MainWindow>>,
    rows: Rc<VecModel<RowData>>,
}

impl App {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            window: RefCell::new(None),
            rows: Rc::new(VecModel::from(rows::sample_rows(ROW_COUNT))),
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
        window.set_status(format!("{ROW_COUNT} sample rows").into());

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

        window.show()?;
        Ok(window)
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

    app.show_window();
    slint::run_event_loop_until_quit()
}
