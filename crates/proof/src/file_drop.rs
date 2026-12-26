//! Explorer file drops, grouped into batches.
//!
//! Slint's own `DropArea` never receives Explorer files on Windows, so this listens to the winit
//! events underneath. winit reports each file on its own and without a position.

use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Duration};

use slint::{
    Timer,
    winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent},
};

#[derive(Debug, PartialEq)]
pub enum DropSignal {
    DragEntered,
    DragLeft,
}

/// Turns single-file events into one highlight signal per drag and one batch per drop.
#[derive(Default)]
pub struct DropCollector {
    hovering: bool,
    batch: Vec<PathBuf>,
}

impl DropCollector {
    pub fn on_event(&mut self, event: &WindowEvent) -> Option<DropSignal> {
        match event {
            WindowEvent::HoveredFile(_) => {
                (!std::mem::replace(&mut self.hovering, true)).then_some(DropSignal::DragEntered)
            }
            WindowEvent::HoveredFileCancelled => self.stop_hovering(),
            WindowEvent::DroppedFile(path) => {
                self.batch.push(path.clone());
                // winit sends no `HoveredFileCancelled` when the drag ends in a drop.
                self.stop_hovering()
            }
            _ => None,
        }
    }

    /// Returns the files dropped since the last call, in the order they arrived.
    pub fn take_batch(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.batch)
    }

    fn stop_hovering(&mut self) -> Option<DropSignal> {
        std::mem::take(&mut self.hovering).then_some(DropSignal::DragLeft)
    }
}

/// Reports drags and drops on `window`. The listener belongs to that window only, so call this for
/// every window that is created.
pub fn install(
    window: &slint::Window,
    on_signal: impl Fn(DropSignal) + 'static,
    on_batch: impl Fn(Vec<PathBuf>) + 'static,
) {
    let collector = Rc::new(RefCell::new(DropCollector::default()));
    let on_batch = Rc::new(on_batch);

    window.on_winit_window_event(move |_, event| {
        let (signal, starts_batch) = {
            let mut collector = collector.borrow_mut();
            let was_empty = collector.batch.is_empty();
            let signal = collector.on_event(event);
            (signal, was_empty && !collector.batch.is_empty())
        };
        if let Some(signal) = signal {
            on_signal(signal);
        }
        if starts_batch {
            // winit sends all files of one drop before the event loop runs its timers again.
            let collector = collector.clone();
            let on_batch = on_batch.clone();
            Timer::single_shot(Duration::ZERO, move || {
                let batch = collector.borrow_mut().take_batch();
                on_batch(batch);
            });
        }
        EventResult::Propagate
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_drop_of_many_files_is_one_ordered_batch() {
        let mut c = DropCollector::default();
        let paths: Vec<PathBuf> = (0..500).map(|i| format!(r"C:\d\{i}.bin").into()).collect();
        for p in &paths {
            c.on_event(&WindowEvent::DroppedFile(p.clone()));
        }
        assert_eq!(c.take_batch(), paths);
        assert!(c.take_batch().is_empty());
    }

    #[test]
    fn hovering_many_files_signals_once() {
        let mut c = DropCollector::default();
        assert_eq!(
            c.on_event(&WindowEvent::HoveredFile("a".into())),
            Some(DropSignal::DragEntered)
        );
        assert_eq!(c.on_event(&WindowEvent::HoveredFile("b".into())), None);
    }

    #[test]
    fn leaving_without_dropping_clears_and_adds_nothing() {
        let mut c = DropCollector::default();
        c.on_event(&WindowEvent::HoveredFile("a".into()));
        assert_eq!(
            c.on_event(&WindowEvent::HoveredFileCancelled),
            Some(DropSignal::DragLeft)
        );
        assert!(c.take_batch().is_empty());
    }

    #[test]
    fn dropping_clears_the_highlight_once() {
        let mut c = DropCollector::default();
        c.on_event(&WindowEvent::HoveredFile("a".into()));
        assert_eq!(
            c.on_event(&WindowEvent::DroppedFile("a".into())),
            Some(DropSignal::DragLeft)
        );
        assert_eq!(c.on_event(&WindowEvent::DroppedFile("b".into())), None);
    }
}
