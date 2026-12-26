//! Updates of the app itself.

use std::{cell::RefCell, rc::Rc};

use crate::app::App;

#[derive(Default)]
pub struct State {
    progress: RefCell<Progress>,
}

/// How far an update is. The Settings page shows this.
#[allow(dead_code, reason = "used by later milestones")]
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Progress {
    /// Nobody has looked yet, or this build has no update address.
    #[default]
    Unknown,
    Checking,
    UpToDate,
    Available {
        version: String,
        notes: String,
    },
    Downloading {
        version: String,
        fraction: f32,
    },
    /// The installer was downloaded and checked.
    Ready {
        version: String,
    },
    Failed(String),
}

#[allow(dead_code, reason = "used by later milestones")]
impl App {
    pub fn update_progress(&self) -> Progress {
        self.updates.progress.borrow().clone()
    }

    /// Looks for a newer version. Only a check the user asked for reports problems.
    pub fn check_for_updates(self: &Rc<Self>, _asked_by_user: bool) {}

    /// Downloads and checks the installer of the available version.
    pub fn download_update(self: &Rc<Self>) {}

    /// Ends the app and starts the installer.
    pub fn install_update(self: &Rc<Self>) {}
}
