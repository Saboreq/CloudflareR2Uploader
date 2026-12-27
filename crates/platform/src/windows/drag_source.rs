//! Real drags from this process onto another window. Only the self test uses this.

use std::{
    cell::Cell,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, LPARAM, S_OK, WPARAM},
        System::{
            Com::IDataObject,
            Ole::{
                DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
                DoDragDrop, IDropSource, IDropSource_Impl, OleInitialize,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
            Threading::GetCurrentThreadId,
        },
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
            },
            Shell::{
                BHID_DataObject, ILFree, IShellItem, SHCreateItemFromIDList,
                SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
            },
            WindowsAndMessaging::{
                GUITHREADINFO, GetGUIThreadInfo, PostMessageW, SetCursorPos, WM_MOUSEMOVE,
            },
        },
    },
    core::{BOOL, HRESULT, HSTRING, Result, implement},
};

/// Holds the files over the window for a moment, and then lets go of them.
#[implement(IDropSource)]
struct Source {
    asked: Cell<u32>,
}

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, _: BOOL, _: MODIFIERKEYS_FLAGS) -> HRESULT {
        self.asked.set(self.asked.get() + 1);
        if self.asked.get() < 8 {
            S_OK
        } else {
            DRAGDROP_S_DROP
        }
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Drops the files at a point of the screen. Returns whether the window took them as copies.
pub fn drag(files: &[PathBuf], x: i32, y: i32) -> std::result::Result<bool, String> {
    let drag = || -> Result<DROPEFFECT> {
        // SAFETY: every pointer outlives its call, and the lists are freed once.
        unsafe {
            // Succeeds as often as it is called on this thread.
            OleInitialize(None)?;
            let mut lists = Vec::new();
            for file in files {
                let mut list = std::ptr::null_mut();
                // The shell knows only backslashes.
                let file = HSTRING::from(std::path::absolute(file)?.as_os_str());
                SHParseDisplayName(&file, None, &mut list, 0, None)?;
                lists.push(list.cast_const());
            }
            // Wine can describe only a single file.
            let data: Result<IDataObject> = match &lists[..] {
                [list] => SHCreateItemFromIDList::<IShellItem>(*list)
                    .and_then(|item| item.BindToHandler(None, &BHID_DataObject)),
                lists => SHCreateShellItemArrayFromIDLists(lists)
                    .and_then(|items| items.BindToHandler(None, &BHID_DataObject)),
            };
            lists.iter().for_each(|list| ILFree(Some(*list)));
            let data = data?;
            let source = IDropSource::from(Source {
                asked: Cell::new(0),
            });
            SetCursorPos(x, y)?;
            let is_done = Arc::new(AtomicBool::new(false));
            let nudging = nudge(GetCurrentThreadId(), is_done.clone());
            let mut effect = DROPEFFECT_NONE;
            let allowed = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
            let result = DoDragDrop(&data, &source, allowed, &mut effect);
            is_done.store(true, Ordering::Relaxed);
            let _ = nudging.join();
            if result.is_err() {
                Err(result.into())
            } else {
                Ok(effect)
            }
        }
    };
    match drag() {
        Ok(effect) => Ok(effect == DROPEFFECT_COPY),
        Err(error) => Err(error.message()),
    }
}

/// Without a real mouse nothing moves, and the loop of a drag waits for messages.
fn nudge(thread: u32, is_done: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut step = 1;
        while !is_done.load(Ordering::Relaxed) {
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: the structure outlives the call and tells its size.
            unsafe {
                if GetGUIThreadInfo(thread, &mut info).is_ok() && !info.hwndCapture.is_invalid() {
                    let _ =
                        PostMessageW(Some(info.hwndCapture), WM_MOUSEMOVE, WPARAM(1), LPARAM(0));
                }
            }
            // Real input as well, there and back again.
            let mut mouse = INPUT {
                r#type: INPUT_MOUSE,
                ..Default::default()
            };
            mouse.Anonymous.mi = MOUSEINPUT {
                dx: step,
                dwFlags: MOUSEEVENTF_MOVE,
                ..Default::default()
            };
            step = -step;
            // SAFETY: the structure is complete, and its size is right.
            unsafe { SendInput(&[mouse], size_of::<INPUT>() as i32) };
            thread::sleep(Duration::from_millis(5));
        }
    })
}
