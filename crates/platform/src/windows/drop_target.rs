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
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{
            DV_E_CLIPFORMAT, DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_POINTER,
            E_UNEXPECTED, HWND, POINTL, S_OK,
        },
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
    core::{HRESULT, Ref, Result, implement},
};

const FILES: FORMATETC = FORMATETC {
    cfFormat: CF_HDROP.0,
    ptd: std::ptr::null_mut(),
    dwAspect: DVASPECT_CONTENT.0,
    lindex: -1,
    tymed: TYMED_HGLOBAL.0 as u32,
};

/// What happens with a drag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropEvent {
    /// Files are dragged over the window, or no longer.
    Hover(bool),
    /// All files of a drop, in order.
    Files(Vec<PathBuf>),
    /// Something was dropped, but its files could not be read.
    Unreadable,
    /// The source gave an unusual answer. This is for the log, and names no files.
    Unusual(String),
}

/// Makes `window` accept files. Call this on the thread that created the window, once for every window.
///
/// `on_event` runs before the drag source continues, so it must only pass files on. It returns false if it
/// cannot.
pub fn register(
    window: isize,
    on_event: impl Fn(DropEvent) -> bool + 'static,
) -> std::result::Result<(), String> {
    let target = IDropTarget::from(DropTarget::new(on_event));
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

/// How often a source is asked again during a drag if its answer made no sense.
const RETRIES: u32 = 20;

/// Whether a drag carries files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Carries {
    Files,
    /// The source says clearly that it has none.
    Other,
    /// It gave another error, which may pass.
    Unknown,
}

/// One drag, from the moment it enters the window. The answer stays the same until it ends, because the
/// effects OLE passes later are not always those of the source.
struct Drag {
    data: IDataObject,
    allowed: DROPEFFECT,
    carries: Carries,
    retries: u32,
    /// The answers of the source, for the log.
    trace: String,
    is_unusual: bool,
}

impl Drag {
    fn new(data: &IDataObject, allowed: DROPEFFECT) -> Self {
        let mut drag = Self {
            data: data.clone(),
            allowed,
            carries: Carries::Unknown,
            retries: 0,
            trace: format!("allowed={:#x}", allowed.0),
            is_unusual: false,
        };
        drag.look();
        drag
    }

    /// Asks the source what it has. A source in another process may fail to answer the short question,
    /// although it has files, so the long one decides.
    fn look(&mut self) {
        // SAFETY: `FILES` is a valid format description.
        let query = unsafe { self.data.QueryGetData(&FILES) };
        if query == S_OK {
            self.carries = Carries::Files;
            return;
        }
        let read = dropped_files(&self.data);
        let code = read.as_ref().err().map_or(S_OK, |error| error.code());
        self.trace += &format!(" query={:#010x} get={:#010x}", query.0, code.0);
        self.carries = match read {
            Ok(files) if !files.is_empty() => Carries::Files,
            _ if is_clear_no(code) => Carries::Other,
            _ => Carries::Unknown,
        };
        self.is_unusual |= self.carries != Carries::Other;
    }

    /// The effect to report. The answer is never "move", because the drag source may then delete the
    /// user's originals.
    fn effect(&self) -> DROPEFFECT {
        // A source that allows nothing at all would not have started a drag.
        let may_copy = self.allowed.contains(DROPEFFECT_COPY) || self.allowed == DROPEFFECT_NONE;
        if self.carries == Carries::Files && may_copy {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        }
    }
}

/// Whether the error says that the source has no files, rather than that asking it went wrong.
fn is_clear_no(code: HRESULT) -> bool {
    matches!(
        code,
        DV_E_FORMATETC | DV_E_TYMED | DV_E_CLIPFORMAT | DV_E_LINDEX | DV_E_DVASPECT
    )
}

#[implement(IDropTarget)]
struct DropTarget {
    drag: RefCell<Option<Drag>>,
    hovering: Cell<bool>,
    on_event: Box<dyn Fn(DropEvent) -> bool>,
}

impl DropTarget {
    fn new(on_event: impl Fn(DropEvent) -> bool + 'static) -> Self {
        Self {
            drag: RefCell::new(None),
            hovering: Cell::new(false),
            on_event: Box::new(on_event),
        }
    }

    fn set_hovering(&self, hovering: bool) {
        if self.hovering.replace(hovering) != hovering {
            (self.on_event)(DropEvent::Hover(hovering));
        }
    }

    /// Keeps the drag and returns the answer to it. The cell is never borrowed while the source is asked,
    /// because OLE may deliver other calls meanwhile.
    fn keep(&self, drag: Drag) -> DROPEFFECT {
        let effect = drag.effect();
        self.drag.replace(Some(drag));
        self.set_hovering(effect == DROPEFFECT_COPY);
        effect
    }

    /// Ends the drag.
    fn end(&self) -> Option<Drag> {
        self.set_hovering(false);
        self.drag.take()
    }

    fn report(&self, drag: &Drag, end: &str) {
        if drag.is_unusual {
            let text = format!("{end}: {} retries={}", drag.trace, drag.retries);
            (self.on_event)(DropEvent::Unusual(text));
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
        answer(effect, |allowed| match data.as_ref() {
            Some(data) => self.keep(Drag::new(data, allowed)),
            None => DROPEFFECT_NONE,
        })
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        answer(effect, |_| {
            let Some(mut drag) = self.drag.take() else {
                return DROPEFFECT_NONE;
            };
            if drag.carries == Carries::Unknown && drag.retries < RETRIES {
                drag.retries += 1;
                drag.look();
            }
            self.keep(drag)
        })
    }

    fn DragLeave(&self) -> Result<()> {
        no_panic(|| {
            if let Some(drag) = self.end() {
                self.report(&drag, "left");
            }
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
            let Some(data) = data.as_ref() else {
                self.end();
                return DROPEFFECT_NONE;
            };
            let mut drag = self.end().unwrap_or_else(|| Drag::new(data, allowed));
            if drag.effect() != DROPEFFECT_COPY {
                self.report(&drag, "refused");
                return DROPEFFECT_NONE;
            }
            let mut files = dropped_files(data);
            for _ in 0..3 {
                let code = match &files {
                    Ok(files) if !files.is_empty() => break,
                    Ok(_) => S_OK,
                    Err(error) => error.code(),
                };
                drag.trace += &format!(" drop={:#010x}", code.0);
                drag.is_unusual = true;
                std::thread::sleep(Duration::from_millis(20));
                files = dropped_files(data);
            }
            let files = files.unwrap_or_default();
            self.report(
                &drag,
                if files.is_empty() {
                    "unreadable"
                } else {
                    "dropped"
                },
            );
            if files.is_empty() {
                (self.on_event)(DropEvent::Unreadable);
                return DROPEFFECT_NONE;
            }
            if (self.on_event)(DropEvent::Files(files)) {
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
    use std::rc::Rc;

    use windows::{
        Win32::{
            Foundation::{E_NOTIMPL, OLE_E_ADVISENOTSUPPORTED, RPC_E_CALL_REJECTED},
            System::{
                Com::{
                    COINIT_APARTMENTTHREADED, CoInitializeEx, IAdviseSink, IDataObject_Impl,
                    IEnumFORMATETC, IEnumSTATDATA,
                },
                Ole::{DROPEFFECT_LINK, DROPEFFECT_MOVE},
            },
            UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName},
        },
        core::{BOOL, HSTRING},
    };

    use super::*;

    const ALL: DROPEFFECT = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);

    /// Hands on the calls to a real source, after it has refused some of them.
    #[implement(IDataObject)]
    struct Flaky {
        real: IDataObject,
        query: HRESULT,
        query_failures: Cell<u32>,
        get: HRESULT,
        get_failures: Cell<u32>,
    }

    fn fails(left: &Cell<u32>) -> bool {
        let count = left.get();
        left.set(count.saturating_sub(1));
        count > 0
    }

    impl IDataObject_Impl for Flaky_Impl {
        fn GetData(&self, format: *const FORMATETC) -> Result<STGMEDIUM> {
            if fails(&self.get_failures) {
                return Err(self.get.into());
            }
            unsafe { self.real.GetData(format) }
        }

        fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
            if fails(&self.query_failures) {
                return self.query;
            }
            unsafe { self.real.QueryGetData(format) }
        }

        fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
            E_NOTIMPL
        }

        fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn EnumFormatEtc(&self, _: u32) -> Result<IEnumFORMATETC> {
            Err(E_NOTIMPL.into())
        }

        fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32> {
            Err(OLE_E_ADVISENOTSUPPORTED.into())
        }

        fn DUnadvise(&self, _: u32) -> Result<()> {
            Err(OLE_E_ADVISENOTSUPPORTED.into())
        }

        fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
            Err(OLE_E_ADVISENOTSUPPORTED.into())
        }
    }

    /// How a source misbehaves.
    #[derive(Default)]
    struct Faults {
        query: (HRESULT, u32),
        get: (HRESULT, u32),
    }

    /// Drops this program's own file, as Explorer describes it, and returns the reported effect with
    /// everything the app was told.
    fn drop_a_file(allowed: DROPEFFECT, faults: Faults) -> (DROPEFFECT, Vec<DropEvent>) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        let target = IDropTarget::from(DropTarget::new(move |event| {
            sink.borrow_mut().push(event);
            true
        }));
        let path = HSTRING::from(std::env::current_exe().unwrap().as_os_str());
        let mut effect = allowed;
        // SAFETY: all calls stay on this thread, and every pointer outlives its call.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let item: IShellItem = SHCreateItemFromParsingName(&path, None).unwrap();
            let data = IDataObject::from(Flaky {
                real: item.BindToHandler(None, &BHID_DataObject).unwrap(),
                query: faults.query.0,
                query_failures: Cell::new(faults.query.1),
                get: faults.get.0,
                get_failures: Cell::new(faults.get.1),
            });
            let (keys, point) = (MODIFIERKEYS_FLAGS(0), POINTL::default());
            target.DragEnter(&data, keys, point, &mut effect).unwrap();
            for _ in 0..8 {
                // OLE may pass anything here. Only the first value is that of the source.
                effect = DROPEFFECT_NONE;
                target.DragOver(keys, point, &mut effect).unwrap();
            }
            if effect == DROPEFFECT_NONE {
                target.DragLeave().unwrap();
            } else {
                effect = DROPEFFECT_NONE;
                target.Drop(&data, keys, point, &mut effect).unwrap();
            }
        }
        drop(target);
        let events = Rc::into_inner(events).expect("the target must be released");
        (effect, events.into_inner())
    }

    fn dropped() -> Vec<DropEvent> {
        let file = std::env::current_exe().unwrap();
        vec![
            DropEvent::Hover(true),
            DropEvent::Hover(false),
            DropEvent::Files(vec![file]),
        ]
    }

    #[test]
    fn a_dropped_file_is_reported_as_copied() {
        let result = drop_a_file(ALL, Faults::default());
        assert_eq!(result, (DROPEFFECT_COPY, dropped()));
    }

    #[test]
    fn a_file_that_may_only_be_moved_is_refused() {
        let result = drop_a_file(DROPEFFECT_MOVE, Faults::default());
        assert_eq!(result, (DROPEFFECT_NONE, vec![]));
    }

    #[test]
    fn a_source_that_answers_oddly_is_asked_again() {
        for (query, get) in [
            // The short question fails for the whole drag.
            ((RPC_E_CALL_REJECTED, u32::MAX), (S_OK, 0)),
            ((HRESULT(1), u32::MAX), (S_OK, 0)),
            ((DV_E_FORMATETC, u32::MAX), (S_OK, 0)),
            // Both questions fail at first.
            ((RPC_E_CALL_REJECTED, 3), (RPC_E_CALL_REJECTED, 3)),
        ] {
            let (effect, mut events) = drop_a_file(ALL, Faults { query, get });
            assert_eq!(effect, DROPEFFECT_COPY, "{query:?} {get:?}");
            let unusual = events.remove(2);
            assert!(matches!(unusual, DropEvent::Unusual(_)), "{unusual:?}");
            assert_eq!(events, dropped());
        }
        // The files cannot be read at first when they are dropped.
        let get = (RPC_E_CALL_REJECTED, 2);
        let (effect, events) = drop_a_file(
            ALL,
            Faults {
                get,
                ..Default::default()
            },
        );
        assert_eq!((effect, events.last()), (DROPEFFECT_COPY, dropped().last()));
    }

    #[test]
    fn a_drop_that_fails_is_never_silent() {
        let get = (RPC_E_CALL_REJECTED, u32::MAX);
        let (effect, events) = drop_a_file(
            ALL,
            Faults {
                get,
                ..Default::default()
            },
        );
        assert_eq!(
            (effect, events.last()),
            (DROPEFFECT_NONE, Some(&DropEvent::Unreadable))
        );

        // Refused from the start: at least the log says why, without the name of the file.
        let query = (RPC_E_CALL_REJECTED, u32::MAX);
        let (effect, events) = drop_a_file(ALL, Faults { query, get });
        assert_eq!(effect, DROPEFFECT_NONE);
        let [DropEvent::Unusual(text)] = &events[..] else {
            panic!("{events:?}");
        };
        assert!(
            text.contains("0x80010001") && !text.contains(".exe"),
            "{text}"
        );
    }

    #[test]
    fn text_is_refused_without_a_word() {
        let no = (DV_E_FORMATETC, u32::MAX);
        let (effect, events) = drop_a_file(ALL, Faults { query: no, get: no });
        assert_eq!((effect, events), (DROPEFFECT_NONE, vec![]));
    }

    #[test]
    fn a_panic_becomes_an_error_and_refuses_the_drop() {
        let mut effect = DROPEFFECT_COPY;
        assert!(answer(&mut effect, |_| panic!("expected by this test")).is_err());
        assert_eq!(effect, DROPEFFECT_NONE);
    }
}
