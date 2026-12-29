//! The tray icon, and what the app does while its window is hidden or minimised.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use slint::{
    ComponentHandle, PhysicalPosition, PhysicalSize, PlatformError, Timer,
    winit_030::WinitWindowAccessor,
};
use uploader_platform::{TrayEvent, notifications as native, shell, startup};

use crate::{
    MainWindow, Tray,
    app::{App, guarded, on_ui},
    dialogs::Dialog,
    settings::Section,
};

#[derive(Default)]
pub struct State {
    icon: RefCell<Option<Tray>>,
    /// An open menu would close if it changed.
    is_menu_open: Cell<bool>,
    /// Whether the window could be seen at the last look.
    was_visible: Cell<bool>,
    /// The queue was paused because the window was hidden, not by the user.
    paused_by_app: Cell<bool>,
    placement: Cell<Option<Placement>>,
}

/// Where the window was before it was hidden. Showing it creates a new one.
#[derive(Clone, Copy)]
struct Placement {
    /// Unknown if the window was maximised from the start.
    normal: Option<(PhysicalPosition, PhysicalSize)>,
    is_maximized: bool,
}

#[derive(Debug, PartialEq)]
enum Step {
    Pause,
    Resume,
}

/// What to do when the window appears or disappears.
fn step(
    is_visible: bool,
    continues: bool,
    is_running: bool,
    is_paused: bool,
    paused_by_app: bool,
) -> Option<Step> {
    if is_visible {
        (paused_by_app && is_running && is_paused).then_some(Step::Resume)
    } else {
        (!continues && is_running && !is_paused).then_some(Step::Pause)
    }
}

impl App {
    pub fn start_tray(self: &Rc<Self>) -> Result<(), PlatformError> {
        let tray = Tray::new()?;
        // The menu may still be open while its entry runs, so everything happens a moment later.
        tray.on_open(|| on_ui(|app| app.show_window()));
        tray.on_hide(|| on_ui(|app| app.hide_window()));
        tray.on_upload_all(|| on_ui(|app| app.upload_from_tray()));
        tray.on_pause_or_resume(|| {
            on_ui(|app| {
                // From now on the user decides.
                app.tray.paused_by_app.set(false);
                app.pause_or_resume();
            });
        });
        tray.on_open_page(|page| {
            on_ui(move |app| {
                app.show_window();
                app.show_page(page);
            });
        });
        tray.on_open_settings(|| on_ui(|app| app.open_settings_from_tray(Section::Connection)));
        tray.on_check_for_updates(|| {
            on_ui(|app| {
                app.open_settings_from_tray(Section::Updates);
                app.check_for_updates(true);
            });
        });
        tray.on_open_logs(|| on_ui(|app| app.open_logs()));
        tray.on_change_start_with_windows(|| on_ui(|app| app.change_start_with_windows()));
        tray.on_exit(|| on_ui(|app| app.exit()));
        *self.tray.icon.borrow_mut() = Some(tray);
        self.refresh_tray();
        self.refresh_startup();
        if let Some(tray) = &*self.tray.icon.borrow() {
            tray.show()?;
        }
        // Slint creates the icon in the event loop.
        self.listen_to_windows(20);
        Ok(())
    }

    /// Slint creates the icon a moment after it was asked to.
    fn listen_to_windows(self: &Rc<Self>, attempts: u32) {
        let app = Rc::downgrade(self);
        Timer::single_shot(Duration::from_millis(100), move || {
            guarded(|| {
                let Some(app) = app.upgrade() else {
                    return;
                };
                let listener = Rc::downgrade(&app);
                let result = native::attach(move |event| {
                    guarded(|| {
                        if let Some(app) = listener.upgrade() {
                            app.tray_event(event);
                        }
                    })
                });
                match result {
                    Ok(()) => {}
                    Err(_) if attempts > 1 => app.listen_to_windows(attempts - 1),
                    Err(error) => app.log.error("App.Tray", &error),
                }
            })
        });
    }

    fn tray_event(&self, event: TrayEvent) {
        match event {
            TrayEvent::NotificationClicked => on_ui(|app| app.notification_clicked()),
            // The entry may have been changed in the Task Manager or the settings.
            TrayEvent::MenuRequested => on_ui(|app| app.refresh_startup()),
            TrayEvent::MenuOpened => self.tray.is_menu_open.set(true),
            TrayEvent::MenuClosed => {
                self.tray.is_menu_open.set(false);
                on_ui(|app| app.refresh_tray());
            }
            // Does nothing if the colours are still the same.
            TrayEvent::SettingsChanged => on_ui(|app| app.apply_theme()),
            // There may be no later.
            TrayEvent::SessionEnding => self.session_ending(),
        }
    }

    pub fn remove_tray(&self) {
        self.tray.icon.take();
    }

    #[cfg(feature = "test-build")]
    pub fn tray_icon(&self) -> Tray {
        let icon = self.tray.icon.borrow();
        icon.as_ref().expect("the tray icon").clone_strong()
    }

    /// Runs after every change of the queue.
    pub fn refresh_tray(&self) {
        if !self.tray.is_menu_open.get()
            && let Some(tray) = &*self.tray.icon.borrow()
        {
            let queue = &self.upload.queue;
            let is_running = queue.is_running();
            tray.set_summary(self.upload_summary().into());
            tray.set_uploading(is_running);
            tray.set_paused(is_running && queue.is_paused());
            tray.set_can_upload(!is_running && queue.totals().queued > 0);
            tray.set_window_visible(self.is_window_visible());
        }
        self.notify_finished_uploads();
    }

    fn refresh_startup(&self) {
        if let Some(tray) = &*self.tray.icon.borrow() {
            tray.set_starts_with_windows(startup::is_enabled());
        }
    }

    // The menu

    fn open_settings_from_tray(self: &Rc<Self>, section: Section) {
        self.show_window();
        self.open_settings(section);
    }

    fn upload_from_tray(self: &Rc<Self>) {
        if self.connection().is_err() {
            // The reason is shown in the window.
            self.show_window();
        }
        self.start_uploads();
    }

    fn open_logs(self: &Rc<Self>) {
        if !shell::open_folder(&self.paths.log_dir()) {
            self.show_window();
            self.show_error("The folder could not be opened");
        }
    }

    fn change_start_with_windows(self: &Rc<Self>) {
        let enable = !startup::is_enabled();
        match startup::set_enabled(enable) {
            Ok(()) => {
                self.change_settings(|settings| settings.start_with_windows = enable);
                self.startup_changed(enable);
            }
            Err(error) => {
                self.log.error("Startup.Write", &error);
                let app = self.clone();
                self.spawn(async move {
                    app.ask(Dialog::message(
                        "Startup setting could not be changed",
                        error,
                    ))
                    .await;
                });
            }
        }
        self.refresh_startup();
    }

    // The window

    pub fn is_window_visible(&self) -> bool {
        self.window()
            .is_some_and(|window| !crate::files_in::is_minimized(window.window()))
    }

    pub fn window_minimized_or_restored(&self) {
        let is_minimized = self.window().is_some() && !self.is_window_visible();
        if is_minimized && self.settings().minimize_to_tray {
            self.hide_window();
        } else {
            self.window_changed();
        }
    }

    /// Pauses or resumes the queue if the window has appeared or disappeared.
    pub fn window_changed(&self) {
        let is_visible = self.is_window_visible();
        if self.tray.was_visible.replace(is_visible) == is_visible {
            return;
        }
        let queue = &self.upload.queue;
        let state = &self.tray;
        let step = step(
            is_visible,
            self.settings().continue_transfers_while_minimized,
            queue.is_running(),
            queue.is_paused(),
            state.paused_by_app.get(),
        );
        state.paused_by_app.set(step == Some(Step::Pause));
        match step {
            Some(Step::Pause) => queue.pause(),
            Some(Step::Resume) => queue.resume(),
            None => {}
        }
        self.refresh_tray();
    }

    /// Remembers where the window is. Called when it moves or changes its size, and before it is hidden.
    pub fn keep_placement(&self, window: &slint::Window) {
        // Slint itself learns of a new size only after this.
        let now = window.with_winit_window(|window| {
            let (position, size) = (window.outer_position().ok()?, window.inner_size());
            Some((
                PhysicalPosition::new(position.x, position.y),
                PhysicalSize::new(size.width, size.height),
                window.is_maximized(),
                window.is_minimized() == Some(true),
            ))
        });
        let Some((position, size, is_maximized, false)) = now.flatten() else {
            return;
        };
        let normal = if is_maximized {
            self.tray.placement.get().and_then(|before| before.normal)
        } else {
            Some((position, size))
        };
        self.tray.placement.set(Some(Placement {
            normal,
            is_maximized,
        }));
    }

    pub fn restore_placement(&self, window: &MainWindow) {
        let Some(placement) = self.tray.placement.get() else {
            return;
        };
        let window = window.window();
        if let Some((position, size)) = placement.normal {
            window.set_size(size);
            // A screen may have been removed in the meantime.
            if uploader_platform::window::is_on_screen(position.x, position.y) {
                window.set_position(position);
            }
        }
        window.set_maximized(placement.is_maximized);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_pauses_only_if_the_settings_say_so() {
        assert_eq!(step(false, false, true, false, false), Some(Step::Pause));
        assert_eq!(step(false, true, true, false, false), None);
        assert_eq!(step(false, false, false, false, false), None);
        // The user paused it, so it is not up to the app to resume it.
        assert_eq!(step(false, false, true, true, false), None);
    }

    #[test]
    fn showing_resumes_only_what_the_app_paused() {
        assert_eq!(step(true, false, true, true, true), Some(Step::Resume));
        // Even if the setting was changed in the meantime.
        assert_eq!(step(true, true, true, true, true), Some(Step::Resume));
        assert_eq!(step(true, false, true, true, false), None);
        assert_eq!(step(true, false, false, false, true), None);
    }
}
