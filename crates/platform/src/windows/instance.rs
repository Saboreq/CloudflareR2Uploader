//! Makes sure that the app runs once per user. The names are those of 1.x, so that both versions see
//! each other.

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
            LocalFree, WAIT_ABANDONED, WAIT_OBJECT_0,
        },
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        Storage::FileSystem::{PIPE_ACCESS_INBOUND, SECURITY_IDENTIFICATION},
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId,
                PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            Threading::{
                CreateMutexW, GetCurrentProcess, OpenProcessToken, ReleaseMutex,
                WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::AllowSetForegroundWindow,
    },
    core::{HSTRING, Owned, PWSTR},
};

pub struct SingleInstance {
    mutex: HANDLE,
    pipe: String,
    ended: Arc<AtomicBool>,
}

const SHOW: &[u8] = b"SHOW\r\n";
/// How long a new copy waits for one that is ending or still starting.
const PATIENCE: Duration = Duration::from_secs(8);

impl SingleInstance {
    /// Returns nothing if the app is running already. `qualifier` separates test copies.
    fn acquire(qualifier: Option<&str>) -> Option<Self> {
        let name = name(qualifier);
        let full = HSTRING::from(format!(r"Local\{name}"));
        // SAFETY: the handle is closed in `drop`, or below.
        unsafe {
            let mutex = CreateMutexW(None, false, &full).ok()?;
            let result = WaitForSingleObject(mutex, 0);
            // An abandoned mutex belonged to a copy that crashed.
            if result == WAIT_OBJECT_0 || result == WAIT_ABANDONED {
                return Some(Self {
                    mutex,
                    pipe: name,
                    ended: Arc::default(),
                });
            }
            let _ = CloseHandle(mutex);
        }
        None
    }

    /// Like `acquire`, but asks a running copy to show its window. A copy that is about to end does not
    /// answer any more, so this one waits for it and takes its place.
    pub fn acquire_or_signal(qualifier: Option<&str>) -> Option<Self> {
        let start = Instant::now();
        loop {
            if let Some(instance) = Self::acquire(qualifier) {
                return Some(instance);
            }
            if Self::signal(qualifier) || start.elapsed() > PATIENCE {
                return None;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Asks the running copy to show its window. Returns false if it does not listen now.
    fn signal(qualifier: Option<&str>) -> bool {
        // Another program may have taken the name first. It must not act as this user.
        let pipe = File::options()
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION.0)
            .open(pipe_path(&name(qualifier)));
        let Ok(mut pipe) = pipe else {
            return false;
        };
        allow_foreground(&pipe);
        pipe.write_all(SHOW).is_ok()
    }

    /// Calls `on_show`, on another thread, whenever a second copy was started. Call it once the app can
    /// show a window; copies that are started earlier wait for it.
    pub fn listen(&self, on_show: impl Fn() + Send + 'static) {
        let path = HSTRING::from(pipe_path(&self.pipe));
        let ended = self.ended.clone();
        thread::spawn(move || {
            while !ended.load(Ordering::Acquire) {
                match receive(&path) {
                    Some(line) if line == SHOW && !ended.load(Ordering::Acquire) => on_show(),
                    Some(_) => {}
                    // Something is wrong with the pipe. Do not use a whole processor core for it.
                    None => thread::sleep(Duration::from_secs(1)),
                }
            }
        });
    }

    /// Answers nobody from now on. Call it as soon as the app can show no window any more. A copy that is
    /// started now waits until this one is gone.
    pub fn stop_listening(&self) {
        if !self.ended.swap(true, Ordering::AcqRel) {
            // Ends the wait for a connection.
            let _ = File::options().write(true).open(pipe_path(&self.pipe));
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        self.stop_listening();
        // SAFETY: this thread owns the mutex, and the handle is not used afterwards.
        unsafe {
            let _ = ReleaseMutex(self.mutex);
            let _ = CloseHandle(self.mutex);
        }
    }
}

/// Windows lets only the program that the user just started bring a window to the front. This passes that
/// right on to the running copy.
fn allow_foreground(pipe: &File) {
    let mut process = 0;
    // SAFETY: the handle is open as long as `pipe`. Without the right, the taskbar button flashes instead.
    unsafe {
        if GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut process).is_ok() {
            let _ = AllowSetForegroundWindow(process);
        }
    }
}

/// Waits for one connection and reads its first line.
fn receive(name: &HSTRING) -> Option<Vec<u8>> {
    // SAFETY: the pipe is closed when `file` is dropped.
    let file = unsafe {
        let pipe = CreateNamedPipeW(
            name,
            PIPE_ACCESS_INBOUND,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            256,
            0,
            None,
        );
        if pipe == INVALID_HANDLE_VALUE {
            return None;
        }
        let file = File::from(OwnedHandle::from_raw_handle(pipe.0));
        // The client may be there already, or have written its line and left. The line can still be read.
        if let Err(error) = ConnectNamedPipe(pipe, None)
            && error.code() != ERROR_PIPE_CONNECTED.to_hresult()
            && error.code() != ERROR_NO_DATA.to_hresult()
        {
            return None;
        }
        file
    };
    let mut line = Vec::new();
    // An error means that the client left. What it wrote before counts.
    let _ = BufReader::new(file.take(256)).read_until(b'\n', &mut line);
    Some(line)
}

fn pipe_path(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

fn name(qualifier: Option<&str>) -> String {
    let mut name = format!("CloudflareR2Uploader.{}", hash(&user_id()));
    if let Some(qualifier) = qualifier.filter(|text| !text.trim().is_empty()) {
        name.push('.');
        name.push_str(&hash(qualifier)[..12]);
    }
    name
}

fn hash(text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    hash[..12]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The security identifier of the user, such as "S-1-5-21-…".
fn user_id() -> String {
    let read = || -> windows::core::Result<String> {
        // SAFETY: the buffer is aligned for `TOKEN_USER` and as long as Windows asked for, and the text
        // is copied before it is freed.
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            let token = Owned::new(token);
            let mut length = 0;
            let _ = GetTokenInformation(*token, TokenUser, None, 0, &mut length);
            let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
            GetTokenInformation(
                *token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                length,
                &mut length,
            )?;
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut text)?;
            let result = text.to_hstring().to_string_lossy();
            LocalFree(Some(HLOCAL(text.0.cast())));
            Ok(result)
        }
    };
    read().unwrap_or_else(|_| {
        let variable = |name| std::env::var(name).unwrap_or_default();
        format!("{}\\{}", variable("USERDOMAIN"), variable("USERNAME"))
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    impl SingleInstance {
        /// The mutex belongs to a thread, so another copy needs one of its own.
        fn acquire_or_signal_elsewhere(qualifier: &str) -> Option<()> {
            let qualifier = qualifier.to_owned();
            thread::spawn(move || Self::acquire_or_signal(Some(&qualifier)).map(drop))
                .join()
                .unwrap()
        }
    }

    #[test]
    fn a_second_copy_reaches_the_first() {
        let qualifier = format!("test-{}", std::process::id());
        let first = SingleInstance::acquire(Some(&qualifier)).unwrap();
        let (sender, receiver) = mpsc::channel();
        first.listen(move || sender.send(()).unwrap());
        // A mutex can be taken twice by the same thread, so the second copy needs its own.
        let second = qualifier.clone();
        let acquired = thread::spawn(move || SingleInstance::acquire(Some(&second)).is_some());
        assert!(!acquired.join().unwrap());
        for _ in 0..20 {
            assert!(SingleInstance::acquire_or_signal_elsewhere(&qualifier).is_none());
            receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        drop(first);
        assert!(SingleInstance::acquire(Some(&qualifier)).is_some());
    }

    #[test]
    fn a_new_copy_takes_the_place_of_one_that_ends() {
        let qualifier = format!("ending-{}", std::process::id());
        let first = SingleInstance::acquire(Some(&qualifier)).unwrap();
        let (sender, receiver) = mpsc::channel();
        first.listen(move || sender.send(()).unwrap());
        thread::sleep(Duration::from_millis(200));
        first.stop_listening();
        let second = qualifier.clone();
        let second =
            thread::spawn(move || SingleInstance::acquire_or_signal(Some(&second)).is_some());
        // The slow part of the end.
        thread::sleep(Duration::from_millis(700));
        assert!(!second.is_finished());
        drop(first);
        assert!(second.join().unwrap());
        assert!(
            receiver.try_recv().is_err(),
            "a request was accepted and lost"
        );
    }

    #[test]
    fn a_copy_started_too_early_waits_for_an_answer() {
        let qualifier = format!("starting-{}", std::process::id());
        let first = SingleInstance::acquire(Some(&qualifier)).unwrap();
        let second = qualifier.clone();
        let second =
            thread::spawn(move || SingleInstance::acquire_or_signal(Some(&second)).is_some());
        thread::sleep(Duration::from_millis(500));
        let (sender, receiver) = mpsc::channel();
        first.listen(move || sender.send(()).unwrap());
        receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!second.join().unwrap());
    }

    #[test]
    fn the_user_is_identified() {
        assert!(user_id().starts_with("S-1-"), "{}", user_id());
        assert_eq!(name(None).len(), "CloudflareR2Uploader.".len() + 24);
        assert_eq!(name(Some("x")).len(), name(None).len() + 13);
    }
}
