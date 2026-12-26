//! Files that are dragged onto the window.

use std::{cell::Cell, rc::Rc};

use slint::{
    ComponentHandle,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{event::WindowEvent, raw_window_handle::HasWindowHandle},
    },
};

use uploader_platform::drop_target::{DropEvent, register};

use crate::{
    MainWindow, Upload,
    app::{App, on_ui},
};

/// The native handle of the window, if it exists already.
pub fn handle(window: &MainWindow) -> Option<isize> {
    let handle = window.window().with_winit_window(native_handle)?;
    (handle != 0).then_some(handle)
}

fn native_handle(window: &slint::winit_030::winit::window::Window) -> isize {
    use slint::winit_030::winit::raw_window_handle::RawWindowHandle;
    match window.window_handle().map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
        _ => 0,
    }
}

/// Asks Windows. Slint's own answer is only updated after its events were handled.
pub fn is_minimized(window: &slint::Window) -> bool {
    window
        .with_winit_window(|window| window.is_minimized() == Some(true))
        .unwrap_or(false)
}

pub fn accept(window: &MainWindow, app: &Rc<App>) {
    // The native window does not exist yet. Its first event is the first chance to set it up, and comes
    // before anything can be dropped.
    let is_ready = Cell::new(false);
    let weak = window.as_weak();
    let was_minimized = Cell::new(false);
    let app = Rc::downgrade(app);
    window.window().on_winit_window_event(move |window, event| {
        // Windows reports minimising as a change of the size.
        if matches!(event, WindowEvent::Resized(_) | WindowEvent::Moved(_)) {
            if let Some(app) = app.upgrade() {
                app.keep_placement(window);
            }
            let is_minimized = is_minimized(window);
            if was_minimized.replace(is_minimized) != is_minimized {
                on_ui(|app| app.window_minimized_or_restored());
            }
        }
        if !is_ready.get()
            && let Some(handle) = window.with_winit_window(native_handle)
        {
            is_ready.set(true);
            let weak = weak.clone();
            let is_dark = weak
                .upgrade()
                .is_some_and(|window| window.global::<crate::Theme>().get_dark());
            uploader_platform::window::set_dark_title_bar(handle, is_dark);
            let result = register(handle, move |event| {
                match event {
                    DropEvent::Hover(hovering) => {
                        if let Some(window) = weak.upgrade() {
                            window.global::<Upload>().set_dragging(hovering);
                        }
                    }
                    // Runs after the drag source has its answer.
                    event => on_ui(move |app| app.handle_drop(event)),
                }
                true
            });
            if let Err(error) = result {
                on_ui(move |app| app.log.error("App.Drop", &error));
            }
        }
        EventResult::Propagate
    });
}

impl App {
    fn handle_drop(self: &Rc<Self>, event: DropEvent) {
        match event {
            DropEvent::Hover(_) => {}
            DropEvent::Files(paths) => {
                self.log
                    .info("App.Drop", &format!("{} items were dropped.", paths.len()));
                self.show_page(crate::Page::Upload);
                self.add_paths(paths);
            }
            DropEvent::Unreadable => {
                self.show_error("The files could not be read. Please drop them again.");
            }
            DropEvent::Unusual(text) => {
                self.log
                    .info("App.Drop", &format!("Unusual answers of a source: {text}"));
            }
        }
    }
}
