//! Short messages in the corner of the window.

use std::{cell::Cell, rc::Rc, time::Duration};

use slint::{ComponentHandle, Model, ModelRc, Timer, VecModel};

use crate::{
    MainWindow, Toast, ToastKind, Toasts,
    app::{App, guarded},
};

const MOST: usize = 2;

#[derive(Default)]
pub struct State {
    items: Rc<VecModel<Toast>>,
    next_id: Cell<i32>,
}

impl App {
    pub fn connect_toasts(self: &Rc<Self>, window: &MainWindow) {
        let toasts = window.global::<Toasts>();
        toasts.set_items(ModelRc::from(self.toasts.items.clone()));
        let app = Rc::downgrade(self);
        toasts.on_dismiss(move |id| {
            guarded(|| {
                if let Some(app) = app.upgrade() {
                    app.dismiss_toast(id);
                }
            })
        });
    }

    pub fn show_success(self: &Rc<Self>, text: impl Into<String>) {
        self.show_toast(text.into(), ToastKind::Success, Duration::from_secs(4));
    }

    /// For something that is neither a success nor an error.
    pub fn show_info(self: &Rc<Self>, text: impl Into<String>) {
        self.show_toast(text.into(), ToastKind::Info, Duration::from_secs(4));
    }

    pub fn show_error(self: &Rc<Self>, text: impl Into<String>) {
        self.show_toast(text.into(), ToastKind::Error, Duration::from_secs(9));
    }

    fn show_toast(self: &Rc<Self>, text: String, kind: ToastKind, time: Duration) {
        let state = &self.toasts;
        let id = state.next_id.get();
        state.next_id.set(id + 1);
        while state.items.row_count() >= MOST {
            state.items.remove(0);
        }
        state.items.push(Toast {
            id,
            text: text.into(),
            kind,
        });
        let app = Rc::downgrade(self);
        Timer::single_shot(time, move || {
            guarded(|| {
                if let Some(app) = app.upgrade() {
                    app.dismiss_toast(id);
                }
            })
        });
    }

    /// Removes what belongs to the page the user has left. Errors stay until they were read.
    pub fn clear_messages(&self) {
        let items = &self.toasts.items;
        for index in (0..items.row_count()).rev() {
            if items
                .row_data(index)
                .is_some_and(|toast| toast.kind != ToastKind::Error)
            {
                items.remove(index);
            }
        }
    }

    fn dismiss_toast(&self, id: i32) {
        let items = &self.toasts.items;
        if let Some(index) = items.iter().position(|toast| toast.id == id) {
            items.remove(index);
        }
    }
}
