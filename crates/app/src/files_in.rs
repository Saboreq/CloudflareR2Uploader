//! What the native window tells the app: files that are dragged onto it, its size, and shortcuts that
//! work wherever the focus is.

use std::{cell::Cell, rc::Rc};

use slint::{
    ComponentHandle,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{
            event::{ElementState, WindowEvent},
            keyboard::{Key, ModifiersState},
            raw_window_handle::HasWindowHandle,
        },
    },
};

use uploader_platform::drop_target::{DropEvent, register};

use crate::{
    MainWindow, Page, Upload,
    app::{App, guarded, on_ui},
    settings::Section,
};

/// The same keys as in version 1. They do not depend on the focus, because Slint has none after a click
/// on a row that disappears.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shortcut {
    Page(Page),
    AddFiles,
    AddFolder,
    Upload,
    Settings,
}

/// `character` is what the key means in the current keyboard layout.
fn shortcut(character: &str, keys: ModifiersState, page: Page) -> Option<Shortcut> {
    const CONTROL_SHIFT: ModifiersState = ModifiersState::CONTROL.union(ModifiersState::SHIFT);
    let character = character.to_lowercase();
    Some(match (keys, character.as_str()) {
        (ModifiersState::ALT, "u") => Shortcut::Page(Page::Upload),
        (ModifiersState::ALT, "b") => Shortcut::Page(Page::Files),
        (ModifiersState::ALT, "a") => Shortcut::Page(Page::Activity),
        (ModifiersState::ALT, "o") => Shortcut::AddFiles,
        (ModifiersState::ALT, "d") => Shortcut::AddFolder,
        (ModifiersState::ALT, "p") => Shortcut::Upload,
        (ModifiersState::CONTROL, ",") => Shortcut::Settings,
        (ModifiersState::CONTROL, "o") if page == Page::Upload => Shortcut::AddFiles,
        (CONTROL_SHIFT, "o") if page == Page::Upload => Shortcut::AddFolder,
        _ => return None,
    })
}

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
    let modifiers = Cell::new(ModifiersState::empty());
    window.window().on_winit_window_event(move |window, event| {
        if let WindowEvent::ModifiersChanged(new) = event {
            modifiers.set(new.state());
        }
        if let WindowEvent::KeyboardInput { event, .. } = event
            && event.state == ElementState::Pressed
            && let Key::Character(character) = &event.logical_key
            && let Some(app) = app.upgrade()
            && let Some(shortcut) = shortcut(character, modifiers.get(), app.page())
        {
            if !event.repeat {
                on_ui(move |app| app.use_shortcut(shortcut));
            }
            return EventResult::PreventDefault;
        }
        // Windows reports minimising as a change of the size.
        if matches!(event, WindowEvent::Resized(_) | WindowEvent::Moved(_)) {
            if let Some(app) = app.upgrade() {
                guarded(|| app.keep_placement(window));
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
    /// Does nothing while something is in front of the page.
    pub fn use_shortcut(self: &Rc<Self>, shortcut: Shortcut) {
        if !self.dialogs.is_empty() || self.are_settings_open() || self.are_folders_open() {
            return;
        }
        match shortcut {
            Shortcut::Page(page) => self.show_page(page),
            Shortcut::AddFiles => self.browse(false),
            Shortcut::AddFolder => self.browse(true),
            Shortcut::Upload if self.upload.queue.totals().queued > 0 => self.start_uploads(),
            Shortcut::Upload => {}
            Shortcut::Settings => self.open_settings(Section::Connection),
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_need_exactly_their_keys() {
        const ALT: ModifiersState = ModifiersState::ALT;
        const CONTROL: ModifiersState = ModifiersState::CONTROL;
        const SHIFT: ModifiersState = ModifiersState::SHIFT;
        let on = shortcut;
        assert_eq!(
            on("b", ALT, Page::Upload),
            Some(Shortcut::Page(Page::Files))
        );
        assert_eq!(
            on("B", ALT, Page::Upload),
            Some(Shortcut::Page(Page::Files))
        );
        assert_eq!(on("o", ALT, Page::Files), Some(Shortcut::AddFiles));
        assert_eq!(on(",", CONTROL, Page::Files), Some(Shortcut::Settings));
        assert_eq!(on("o", CONTROL, Page::Upload), Some(Shortcut::AddFiles));
        let folder = on("O", CONTROL | SHIFT, Page::Upload);
        assert_eq!(folder, Some(Shortcut::AddFolder));
        // Not on other pages, and not while text is typed, also with AltGr.
        assert_eq!(on("o", CONTROL, Page::Files), None);
        assert_eq!(on("a", ModifiersState::empty(), Page::Upload), None);
        assert_eq!(on("a", CONTROL | ALT, Page::Upload), None);
        assert_eq!(on("ą", ALT, Page::Upload), None);
    }
}
