//! The Files page.

use std::rc::Rc;

use crate::{MainWindow, app::App};

#[derive(Default)]
pub struct State {}

impl App {
    pub fn connect_files(self: &Rc<Self>, _window: &MainWindow) {}

    /// The page was opened.
    pub fn files_shown(self: &Rc<Self>) {}

    /// Another bucket was chosen, or the settings of this one changed.
    pub fn files_connection_changed(self: &Rc<Self>) {}
}
