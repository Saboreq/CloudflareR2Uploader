//! The settings.

use std::rc::Rc;

use crate::{MainWindow, app::App, dialogs::Dialog};

#[derive(Default)]
pub struct State {}

/// A part of the settings.
#[allow(dead_code, reason = "used by the pages of later milestones")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Connection,
    Updates,
}

impl App {
    pub fn connect_settings(self: &Rc<Self>, _window: &MainWindow) {}

    pub fn open_settings(self: &Rc<Self>, _section: Section) {
        let app = self.clone();
        self.spawn(async move {
            app.ask(Dialog::message(
                "Settings are not ready yet",
                "This test version uses the settings and credentials of version 1.x.",
            ))
            .await;
        });
    }
}
