//! The Activity page.

use std::rc::Rc;

use crate::{MainWindow, app::App};

#[derive(Default)]
pub struct State {}

impl App {
    pub fn connect_activity(self: &Rc<Self>, _window: &MainWindow) {}

    /// The page was opened.
    pub fn activity_shown(self: &Rc<Self>) {}

    /// An entry was added to the history.
    pub fn activity_recorded(self: &Rc<Self>, _record: &uploader_core::activity::Record) {}
}
