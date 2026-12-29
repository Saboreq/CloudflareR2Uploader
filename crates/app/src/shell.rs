//! The header: connection, bucket and pages.

use std::{cell::Cell, cell::RefCell, rc::Rc};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tokio_util::sync::CancellationToken;
use uploader_core::text;

use crate::{
    ConnectionState, MainWindow, Names, Page, Shell,
    app::{App, guarded},
    settings::Section,
    upload::shorten,
};

pub struct State {
    page: Cell<Page>,
    unread: Cell<usize>,
    connection: RefCell<(ConnectionState, String)>,
    check: RefCell<CancellationToken>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            page: Cell::new(Page::Upload),
            unread: Cell::new(0),
            connection: RefCell::new((ConnectionState::NotConfigured, String::new())),
            check: Default::default(),
        }
    }
}

/// "0123abcd… · auto". Every R2 bucket is in the region "auto".
fn account(id: &str) -> String {
    let id = match id {
        "" => "no account".to_owned(),
        id if text::utf16_len(id) > 12 => format!("{}…", text::truncate_utf16(id, 8)),
        id => id.to_owned(),
    };
    format!("{id} · auto")
}

impl App {
    pub fn connect_shell(self: &Rc<Self>, window: &MainWindow) {
        window
            .global::<Names>()
            .on_shorten(|stem, tail, fraction| shorten(&stem, &tail, fraction).into());
        let shell = window.global::<Shell>();
        shell.set_title(concat!("Cloudflare R2 Uploader ", env!("CARGO_PKG_VERSION")).into());
        shell.set_page(self.shell.page.get());
        let app = Rc::downgrade(self);
        shell.on_page_changed(move |page| {
            guarded(|| {
                if let Some(app) = app.upgrade() {
                    app.show_page(page);
                }
            })
        });
        let app = Rc::downgrade(self);
        shell.on_select_bucket(move |index| {
            guarded(|| {
                if let Some(app) = app.upgrade() {
                    let settings = app.settings();
                    let profile = settings.bucket_profiles.get(index as usize);
                    if let Some(profile) = profile {
                        app.select_profile(&profile.id);
                    }
                }
            })
        });
        let app = Rc::downgrade(self);
        shell.on_check_connection(move || {
            guarded(|| {
                if let Some(app) = app.upgrade() {
                    app.check_connection();
                }
            })
        });
        let app = Rc::downgrade(self);
        shell.on_open_settings(move || {
            guarded(|| {
                if let Some(app) = app.upgrade() {
                    app.open_settings(Section::Connection);
                }
            })
        });
        self.push_shell(window);
    }

    /// Opens a page. Pages take their time to load only while they are visible.
    pub fn show_page(self: &Rc<Self>, page: Page) {
        if self.shell.page.replace(page) != page {
            self.clear_messages();
            self.close_folders();
        }
        self.refresh_shell();
        self.page_shown();
    }

    pub fn page(&self) -> Page {
        self.shell.page.get()
    }

    /// Tells the visible page that it can be seen now.
    pub fn page_shown(self: &Rc<Self>) {
        if self.page() != Page::Files {
            // Pictures and the process that draws them are not needed on other pages.
            self.release_preview();
        }
        match self.page() {
            Page::Upload => {}
            Page::Files => self.files_shown(),
            Page::Activity => self.activity_shown(),
        }
    }

    /// The number next to "Activity".
    pub fn unread(&self) -> usize {
        self.shell.unread.get()
    }

    pub fn set_unread(&self, unread: usize) {
        self.shell.unread.set(unread);
        self.refresh_shell();
    }

    pub fn refresh_shell(&self) {
        if let Some(window) = self.window() {
            self.push_shell(&window);
        }
    }

    fn push_shell(&self, window: &MainWindow) {
        let shell = window.global::<Shell>();
        let settings = self.settings();
        let profiles = &settings.bucket_profiles;
        let names = profiles.iter().map(|profile| profile.display_name().into());
        let active = profiles
            .iter()
            .position(|profile| profile.id == settings.active_bucket_profile_id);
        shell.set_buckets(ModelRc::from(Rc::new(
            names.collect::<VecModel<SharedString>>(),
        )));
        shell.set_bucket(active.map_or(-1, |index| index as i32));
        shell.set_account(account(&settings.active_profile().account_id).into());
        shell.set_page(self.shell.page.get());
        shell.set_unread(self.shell.unread.get() as i32);
        let (state, text) = &*self.shell.connection.borrow();
        shell.set_connection(*state);
        shell.set_connection_text(text.into());
    }

    fn set_connection(&self, state: ConnectionState, text: impl Into<String>) {
        *self.shell.connection.borrow_mut() = (state, text.into());
        self.refresh_shell();
    }

    /// Reads one entry of the bucket, to show whether it can be used.
    pub fn check_connection(self: &Rc<Self>) {
        let cancel = CancellationToken::new();
        self.shell.check.replace(cancel.clone()).cancel();
        let Ok(connection) = self.connection() else {
            self.set_connection(ConnectionState::NotConfigured, "Not configured");
            return;
        };
        self.set_connection(ConnectionState::Checking, "Checking…");
        let app = self.clone();
        self.spawn(async move {
            let running = cancel.clone();
            let result = app
                .run(async move { connection.test(&running).await })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            match result {
                Ok(()) => app.set_connection(ConnectionState::Connected, "Connected"),
                Err(error) => {
                    app.set_connection(ConnectionState::Failed, error.explain().headline);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_account_ids_are_shortened() {
        assert_eq!(account(""), "no account · auto");
        assert_eq!(account("abc"), "abc · auto");
        assert_eq!(
            account("0123456789abcdef0123456789abcdef"),
            "01234567… · auto"
        );
    }
}
