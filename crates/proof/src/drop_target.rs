//! An OLE drop target that takes files as copies only.
//!
//! winit 0.30 registers a target of its own, but leaves the source's allowed effects unchanged when
//! files are dropped. The source is then told "copy, move and link", and may delete the originals.

use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    rc::Rc,
};

use slint::winit_030::{
    EventResult, WinitWindowAccessor,
    winit::{
        event::WindowEvent,
        raw_window_handle::{HasWindowHandle, RawWindowHandle},
        window::Window as WinitWindow,
    },
};
use windows::{
    Win32::{
        Foundation::{E_POINTER, E_UNEXPECTED, HWND, POINTL, S_OK},
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, TYMED_HGLOBAL},
            Ole::{
                CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget,
                IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::Shell::{DragQueryFileW, HDROP},
    },
    core::{Ref, Result, implement},
};

use crate::file_drop::{DropCollector, DropSignal, drop_effect};

const FILES: FORMATETC = FORMATETC {
    cfFormat: CF_HDROP.0,
    ptd: std::ptr::null_mut(),
    dwAspect: DVASPECT_CONTENT.0,
    lindex: -1,
    tymed: TYMED_HGLOBAL.0 as u32,
};

/// Implements `file_drop::install` on Windows.
pub fn install(
    window: &slint::Window,
    on_signal: impl Fn(DropSignal) + 'static,
    on_batch: impl Fn(Vec<PathBuf>) + 'static,
) {
    let on_batch = Rc::new(on_batch);
    let target = DropTarget::new(on_signal, move |batch| {
        // This runs from the event loop, after `Drop` has returned to the drag source.
        let on_batch = on_batch.clone();
        slint::spawn_local(async move { on_batch(batch) }).is_ok()
    });

    // The native window does not exist yet. Its first event is the first chance to register, and
    // comes before anything can be dropped.
    let waiting = Cell::new(Some(IDropTarget::from(target)));
    window.on_winit_window_event(move |window, _| {
        if let Some(target) = waiting.take() {
            match window.with_winit_window(|window| register(window, &target)) {
                Some(Ok(())) => {}
                Some(Err(error)) => eprintln!("Files cannot be dropped: {error}"),
                None => waiting.set(Some(target)),
            }
        }
        EventResult::Propagate
    });
}

/// Replaces winit's drop target. OLE then holds the only reference to the new one, and winit revokes
/// it when the window is destroyed.
fn register(window: &WinitWindow, target: &IDropTarget) -> Result<()> {
    let handle = window.window_handle().map(|handle| handle.as_raw());
    let Ok(RawWindowHandle::Win32(handle)) = handle else {
        return Err(E_UNEXPECTED.into());
    };
    let window = HWND(handle.hwnd.get() as *mut _);
    // SAFETY: the window exists and belongs to this thread, on which winit has initialised OLE.
    unsafe {
        // This fails only if nothing is registered, which is just as good.
        let _ = RevokeDragDrop(window);
        RegisterDragDrop(window, target)
    }
}

#[implement(IDropTarget)]
struct DropTarget {
    collector: RefCell<DropCollector>,
    /// Whether the current drag carries files.
    has_files: Cell<bool>,
    on_signal: Box<dyn Fn(DropSignal)>,
    /// Hands over a batch without waiting for it to be handled. Returns false if that is impossible.
    deliver: Box<dyn Fn(Vec<PathBuf>) -> bool>,
}

impl DropTarget {
    fn new(
        on_signal: impl Fn(DropSignal) + 'static,
        deliver: impl Fn(Vec<PathBuf>) -> bool + 'static,
    ) -> Self {
        Self {
            collector: RefCell::default(),
            has_files: Cell::new(false),
            on_signal: Box::new(on_signal),
            deliver: Box::new(deliver),
        }
    }

    fn effect(&self, allowed: DROPEFFECT) -> DROPEFFECT {
        DROPEFFECT(drop_effect(self.has_files.get(), allowed.0))
    }

    /// Feeds the events winit would have sent to the shared collector.
    fn report(&self, events: impl IntoIterator<Item = WindowEvent>) {
        for event in events {
            let signal = self.collector.borrow_mut().on_event(&event);
            if let Some(signal) = signal {
                (self.on_signal)(signal);
            }
        }
    }
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        answer(effect, |allowed| {
            self.has_files.set(data.as_ref().is_some_and(has_files));
            let effect = self.effect(allowed);
            if effect == DROPEFFECT_COPY {
                self.report([WindowEvent::HoveredFile(PathBuf::new())]);
            }
            effect
        })
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        answer(effect, |allowed| self.effect(allowed))
    }

    fn DragLeave(&self) -> Result<()> {
        no_panic(|| {
            self.has_files.set(false);
            self.report([WindowEvent::HoveredFileCancelled]);
        })
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        answer(effect, |allowed| {
            let files = match data.as_ref() {
                Some(data) if self.effect(allowed) == DROPEFFECT_COPY => {
                    dropped_files(data).unwrap_or_default()
                }
                _ => Vec::new(),
            };
            self.has_files.set(false);
            self.report(files.into_iter().map(WindowEvent::DroppedFile));
            // Clears the highlight if there was nothing to take.
            self.report([WindowEvent::HoveredFileCancelled]);

            let batch = self.collector.borrow_mut().take_batch();
            if !batch.is_empty() && (self.deliver)(batch) {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_NONE
            }
        })
    }
}

/// Passes the effects the source allows to `decide` and reports its answer.
fn answer(effect: *mut DROPEFFECT, decide: impl FnOnce(DROPEFFECT) -> DROPEFFECT) -> Result<()> {
    if effect.is_null() {
        return Err(E_POINTER.into());
    }
    // SAFETY: OLE passes a valid pointer for the length of the call.
    let allowed = unsafe { effect.replace(DROPEFFECT_NONE) };
    let decided = no_panic(|| decide(allowed))?;
    // SAFETY: as above.
    unsafe { effect.write(decided) };
    Ok(())
}

/// A panic must not reach OLE, so it becomes an error code.
fn no_panic<T>(action: impl FnOnce() -> T) -> Result<T> {
    catch_unwind(AssertUnwindSafe(action)).map_err(|_| E_UNEXPECTED.into())
}

fn has_files(data: &IDataObject) -> bool {
    // SAFETY: `FILES` is a valid format description.
    unsafe { data.QueryGetData(&FILES) == S_OK }
}

/// Releases the storage medium in every case, including a panic.
struct Medium(STGMEDIUM);

impl Drop for Medium {
    fn drop(&mut self) {
        // SAFETY: `GetData` filled in the medium and passed its ownership to us.
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

/// Returns the paths in the order of the drop.
fn dropped_files(data: &IDataObject) -> Result<Vec<PathBuf>> {
    // SAFETY: `FILES` asks for global memory holding a file list, so `hGlobal` is the field in use
    // and is a valid `HDROP` until the medium is released.
    unsafe {
        let medium = Medium(data.GetData(&FILES)?);
        let list = HDROP(medium.0.u.hGlobal.0);
        let count = DragQueryFileW(list, u32::MAX, None);
        Ok((0..count)
            .map(|index| {
                let length = DragQueryFileW(list, index, None) as usize;
                // Windows also writes a terminating zero.
                let mut path = vec![0; length + 1];
                let written = DragQueryFileW(list, index, Some(&mut path)) as usize;
                OsString::from_wide(&path[..written]).into()
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use windows::{
        Win32::{
            System::{
                Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
                Ole::{DROPEFFECT_LINK, DROPEFFECT_MOVE},
            },
            UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName},
        },
        core::HSTRING,
    };

    use super::*;

    /// Drops this program's own file, as Explorer describes it, and returns the reported effect with
    /// everything the app was told.
    fn drop_a_file(allowed: DROPEFFECT) -> (DROPEFFECT, Vec<DropSignal>, Vec<Vec<PathBuf>>) {
        let signals = Rc::new(RefCell::new(Vec::new()));
        let batches = Rc::new(RefCell::new(Vec::new()));
        let mut effect = allowed;
        {
            let (signals, batches) = (signals.clone(), batches.clone());
            let target = IDropTarget::from(DropTarget::new(
                move |signal| signals.borrow_mut().push(signal),
                move |batch| {
                    batches.borrow_mut().push(batch);
                    true
                },
            ));
            let path = HSTRING::from(std::env::current_exe().unwrap().as_os_str());
            // SAFETY: all calls stay on this thread, and every pointer outlives its call.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let item: IShellItem = SHCreateItemFromParsingName(&path, None).unwrap();
                let data: IDataObject = item.BindToHandler(None, &BHID_DataObject).unwrap();
                let (keys, point) = (MODIFIERKEYS_FLAGS(0), POINTL::default());

                target.DragEnter(&data, keys, point, &mut effect).unwrap();
                let entered = effect;
                effect = allowed;
                target.DragOver(keys, point, &mut effect).unwrap();
                assert_eq!(effect, entered);
                effect = allowed;
                target.Drop(&data, keys, point, &mut effect).unwrap();
                assert_eq!(effect, entered);
            }
        }
        let signals = Rc::into_inner(signals).expect("the target must be released");
        (effect, signals.into_inner(), batches.take())
    }

    #[test]
    fn a_dropped_file_is_reported_as_copied() {
        let (effect, signals, batches) =
            drop_a_file(DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK);
        assert_eq!(effect, DROPEFFECT_COPY);
        assert_eq!(signals, [DropSignal::DragEntered, DropSignal::DragLeft]);
        assert_eq!(batches, [[std::env::current_exe().unwrap()]]);
    }

    #[test]
    fn a_file_that_may_only_be_moved_is_refused() {
        let (effect, signals, batches) = drop_a_file(DROPEFFECT_MOVE);
        assert_eq!(effect, DROPEFFECT_NONE);
        assert!(signals.is_empty() && batches.is_empty());
    }

    #[test]
    fn a_panic_becomes_an_error_and_refuses_the_drop() {
        let mut effect = DROPEFFECT_COPY;
        assert!(answer(&mut effect, |_| panic!("expected by this test")).is_err());
        assert_eq!(effect, DROPEFFECT_NONE);
    }
}
