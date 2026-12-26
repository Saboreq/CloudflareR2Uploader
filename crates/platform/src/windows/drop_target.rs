//! An OLE drop target that takes files as copies only.
//!
//! winit 0.30 registers a target of its own, but leaves the source's allowed effects unchanged when
//! files are dropped. The source is then told "copy, move and link", and may delete the originals.

use std::{
    cell::Cell,
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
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

const FILES: FORMATETC = FORMATETC {
    cfFormat: CF_HDROP.0,
    ptd: std::ptr::null_mut(),
    dwAspect: DVASPECT_CONTENT.0,
    lindex: -1,
    tymed: TYMED_HGLOBAL.0 as u32,
};

/// Makes `window` accept files. Call this on the thread that created the window, once for every window.
///
/// `on_hover` is told when files are dragged over the window and when that ends. `on_drop` gets all files
/// of a drop in order. It runs before the drag source continues, so it must only pass them on, and it
/// returns false if it cannot.
pub fn register(
    window: isize,
    on_hover: impl Fn(bool) + 'static,
    on_drop: impl Fn(Vec<PathBuf>) -> bool + 'static,
) -> std::result::Result<(), String> {
    let target = IDropTarget::from(DropTarget::new(on_hover, on_drop));
    let window = HWND(window as *mut _);
    // SAFETY: the window belongs to this thread, on which winit has initialised OLE. OLE holds the only
    // reference to the target, and winit revokes it when the window is destroyed.
    unsafe {
        // Removes winit's own target. This fails only if there is none, which is just as good.
        let _ = RevokeDragDrop(window);
        RegisterDragDrop(window, &target)
    }
    .map_err(|error| error.message())
}

/// The effect to report. The answer is never "move", because the drag source may then delete the user's
/// originals.
fn drop_effect(has_files: bool, allowed: DROPEFFECT) -> DROPEFFECT {
    if has_files && allowed.contains(DROPEFFECT_COPY) {
        DROPEFFECT_COPY
    } else {
        DROPEFFECT_NONE
    }
}

#[implement(IDropTarget)]
struct DropTarget {
    /// Whether the current drag carries files.
    has_files: Cell<bool>,
    hovering: Cell<bool>,
    on_hover: Box<dyn Fn(bool)>,
    on_drop: Box<dyn Fn(Vec<PathBuf>) -> bool>,
}

impl DropTarget {
    fn new(
        on_hover: impl Fn(bool) + 'static,
        on_drop: impl Fn(Vec<PathBuf>) -> bool + 'static,
    ) -> Self {
        Self {
            has_files: Cell::new(false),
            hovering: Cell::new(false),
            on_hover: Box::new(on_hover),
            on_drop: Box::new(on_drop),
        }
    }

    fn effect(&self, allowed: DROPEFFECT) -> DROPEFFECT {
        drop_effect(self.has_files.get(), allowed)
    }

    fn set_hovering(&self, hovering: bool) {
        if self.hovering.replace(hovering) != hovering {
            (self.on_hover)(hovering);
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
                self.set_hovering(true);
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
            self.set_hovering(false);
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
            self.set_hovering(false);
            if !files.is_empty() && (self.on_drop)(files) {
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
    use std::{cell::RefCell, rc::Rc};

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
    fn drop_a_file(allowed: DROPEFFECT) -> (DROPEFFECT, Vec<bool>, Vec<Vec<PathBuf>>) {
        let signals = Rc::new(RefCell::new(Vec::new()));
        let batches = Rc::new(RefCell::new(Vec::new()));
        let mut effect = allowed;
        {
            let (signals, batches) = (signals.clone(), batches.clone());
            let target = IDropTarget::from(DropTarget::new(
                move |hover| signals.borrow_mut().push(hover),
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
        assert_eq!(signals, [true, false]);
        assert_eq!(batches, [[std::env::current_exe().unwrap()]]);
    }

    #[test]
    fn a_file_that_may_only_be_moved_is_refused() {
        let (effect, signals, batches) = drop_a_file(DROPEFFECT_MOVE);
        assert_eq!(effect, DROPEFFECT_NONE);
        assert!(signals.is_empty() && batches.is_empty());
    }

    #[test]
    fn only_files_that_may_be_copied_are_accepted() {
        let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        assert_eq!(drop_effect(true, all), DROPEFFECT_COPY);
        assert_eq!(drop_effect(true, DROPEFFECT_MOVE), DROPEFFECT_NONE);
        assert_eq!(drop_effect(false, all), DROPEFFECT_NONE);
    }

    #[test]
    fn a_panic_becomes_an_error_and_refuses_the_drop() {
        let mut effect = DROPEFFECT_COPY;
        assert!(answer(&mut effect, |_| panic!("expected by this test")).is_err());
        assert_eq!(effect, DROPEFFECT_NONE);
    }
}
