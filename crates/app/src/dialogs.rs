//! Questions and messages in front of the window. One is shown at a time.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    future::Future,
    rc::Rc,
};

use slint::{ComponentHandle, ModelRc, VecModel};
use tokio::sync::oneshot;
use uploader_r2::error::Error;

use crate::{ButtonKind, DialogButton, DialogData, Dialogs, Layers, MainWindow, app::App};

/// Returns what is wrong with the text, if anything.
type Check = Box<dyn Fn(&str) -> Option<String>>;

pub struct Dialog {
    pub data: DialogData,
    check: Option<Check>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    /// The first button is 0.
    pub button: usize,
    pub text: String,
    pub option: bool,
}

struct Waiting {
    id: u64,
    dialog: Dialog,
    reply: oneshot::Sender<Option<Reply>>,
}

#[derive(Default)]
pub struct State {
    /// The first one is shown.
    waiting: RefCell<VecDeque<Waiting>>,
    next_id: Cell<u64>,
    /// Holds the visible dialog, so that every dialog gets elements of its own.
    shown: Rc<VecModel<DialogData>>,
}

impl State {
    pub fn is_empty(&self) -> bool {
        self.waiting.borrow().is_empty()
    }
}

impl Dialog {
    pub fn new(title: impl Into<String>, message: impl Into<String>) -> Self {
        let data = DialogData {
            title: title.into().into(),
            message: message.into().into(),
            ..Default::default()
        };
        Self { data, check: None }
    }

    pub fn message(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(title, message).buttons(&[("Close", ButtonKind::Normal)])
    }

    #[allow(dead_code, reason = "used by the pages of later milestones")]
    pub fn error(error: &Error) -> Self {
        let explanation = error.explain();
        let mut dialog = Self::message(explanation.headline, explanation.detail);
        dialog.data.is_error = true;
        dialog.data.details = error.technical().into();
        dialog
    }

    /// The first button is the main one, and answers to Enter.
    pub fn buttons(mut self, buttons: &[(&str, ButtonKind)]) -> Self {
        let buttons = buttons.iter().map(|(text, kind)| DialogButton {
            text: (*text).into(),
            kind: *kind,
        });
        self.data.buttons = ModelRc::from(Rc::new(buttons.collect::<VecModel<_>>()));
        self
    }

    pub fn subject(mut self, subject: impl Into<String>) -> Self {
        self.data.subject = subject.into().into();
        self
    }

    /// Adds a text field. `selection` is how much of the text is selected at first, or nothing for all of
    /// it. `check` returns what is wrong with a text, and the main button stays off until it is fine.
    #[allow(dead_code, reason = "used by the pages of later milestones")]
    pub fn input(
        mut self,
        label: &str,
        text: &str,
        selection: Option<usize>,
        check: impl Fn(&str) -> Option<String> + 'static,
    ) -> Self {
        self.data.has_input = true;
        self.data.input_label = label.into();
        self.data.input = text.into();
        self.data.selection = selection.map_or(-1, |length| length as i32);
        self.check = Some(Box::new(check));
        self
    }

    pub fn option(mut self, option: &str) -> Self {
        self.data.option = option.into();
        self
    }
}

impl App {
    pub fn connect_dialogs(self: &Rc<Self>, window: &MainWindow) {
        let dialogs = window.global::<Dialogs>();
        dialogs.set_shown(ModelRc::from(self.dialogs.shown.clone()));
        let app = Rc::downgrade(self);
        dialogs.on_closed(move |button, text, option| {
            if let Some(app) = app.upgrade() {
                app.dialog_closed(usize::try_from(button).ok().map(|button| Reply {
                    button,
                    text: text.into(),
                    option,
                }));
            }
        });
        let app = Rc::downgrade(self);
        dialogs.on_edited(move |text| {
            if let Some(app) = app.upgrade() {
                app.check_dialog(&text);
            }
        });
        let is_open = !self.dialogs.waiting.borrow().is_empty();
        window.global::<Layers>().set_dialog(is_open);
        self.check_first_text();
    }

    /// Shows a dialog and returns the answer, or nothing if it was closed. Opens the window if needed.
    pub async fn ask(self: &Rc<Self>, dialog: Dialog) -> Option<Reply> {
        self.ask_until(dialog, std::future::pending()).await
    }

    /// Like `ask`, but takes the question back once `outdated` ends.
    pub async fn ask_until(
        self: &Rc<Self>,
        dialog: Dialog,
        outdated: impl Future<Output = ()>,
    ) -> Option<Reply> {
        let state = &self.dialogs;
        let id = state.next_id.get();
        state.next_id.set(id + 1);
        let (reply, answer) = oneshot::channel();
        state
            .waiting
            .borrow_mut()
            .push_back(Waiting { id, dialog, reply });
        if state.waiting.borrow().len() == 1 {
            self.show_first_dialog();
        }
        if !self.is_window_visible() {
            self.show_window();
        }
        tokio::select! {
            answer = answer => answer.ok().flatten(),
            () = outdated => {
                let first = state.waiting.borrow().front().map(|waiting| waiting.id);
                if first == Some(id) {
                    self.dialog_closed(None);
                } else {
                    state.waiting.borrow_mut().retain(|waiting| waiting.id != id);
                }
                None
            }
        }
    }

    /// Shows a message as soon as the window is open, but does not open it for this.
    pub fn tell(&self, dialog: Dialog) {
        let state = &self.dialogs;
        let id = state.next_id.get();
        state.next_id.set(id + 1);
        let reply = oneshot::channel().0;
        let mut waiting = state.waiting.borrow_mut();
        waiting.push_back(Waiting { id, dialog, reply });
        let is_first = waiting.len() == 1;
        drop(waiting);
        if is_first {
            self.show_first_dialog();
        }
    }

    fn show_first_dialog(&self) {
        let data = {
            let waiting = self.dialogs.waiting.borrow();
            waiting.front().map(|waiting| waiting.dialog.data.clone())
        };
        if let Some(window) = self.window() {
            window.global::<Layers>().set_dialog(data.is_some());
        }
        self.dialogs.shown.set_vec(Vec::from_iter(data));
        self.check_first_text();
    }

    fn check_first_text(&self) {
        let text = {
            let waiting = self.dialogs.waiting.borrow();
            let first = waiting.front();
            first.map_or_else(String::new, |waiting| waiting.dialog.data.input.to_string())
        };
        self.check_dialog(&text);
    }

    fn problem_with(&self, text: &str) -> Option<String> {
        let waiting = self.dialogs.waiting.borrow();
        waiting.front()?.dialog.check.as_ref()?(text)
    }

    fn check_dialog(&self, text: &str) {
        let error = self.problem_with(text);
        if let Some(window) = self.window() {
            let error = error.unwrap_or_default();
            window.global::<Dialogs>().set_error(error.into());
        }
    }

    fn dialog_closed(&self, reply: Option<Reply>) {
        if let Some(reply) = &reply
            && reply.button == 0
            && self.problem_with(&reply.text).is_some()
        {
            // The button is off, but there may be other ways to press it.
            return;
        }
        let first = self.dialogs.waiting.borrow_mut().pop_front();
        self.show_first_dialog();
        if let Some(first) = first {
            // The question may have been taken back.
            let _ = first.reply.send(reply);
        }
    }

    /// Whether a dialog is open.
    #[cfg(feature = "test-build")]
    pub fn dialog_title(&self) -> Option<String> {
        let waiting = self.dialogs.waiting.borrow();
        Some(waiting.front()?.dialog.data.title.to_string())
    }
}
