//! Makes sure that the app runs once per user. The names are those of 1.x, so that both versions see
//! each other.

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::windows::io::{FromRawHandle, OwnedHandle},
    thread,
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree,
            WAIT_ABANDONED, WAIT_OBJECT_0,
        },
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        Storage::FileSystem::PIPE_ACCESS_INBOUND,
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            Threading::{
                CreateMutexW, GetCurrentProcess, OpenProcessToken, ReleaseMutex,
                WaitForSingleObject,
            },
        },
    },
    core::{HSTRING, Owned, PWSTR},
};

pub struct SingleInstance {
    mutex: HANDLE,
    pipe: String,
}

impl SingleInstance {
    /// Returns nothing if the app is running already. `qualifier` separates test copies.
    pub fn acquire(qualifier: Option<&str>) -> Option<Self> {
        let name = name(qualifier);
        let full = HSTRING::from(format!(r"Local\{name}"));
        // SAFETY: the handle is closed in `drop`, or below.
        unsafe {
            let mutex = CreateMutexW(None, false, &full).ok()?;
            let result = WaitForSingleObject(mutex, 0);
            // An abandoned mutex belonged to a copy that crashed.
            if result == WAIT_OBJECT_0 || result == WAIT_ABANDONED {
                return Some(Self { mutex, pipe: name });
            }
            let _ = CloseHandle(mutex);
        }
        None
    }

    /// Asks the running copy to show its window.
    pub fn signal(qualifier: Option<&str>) -> bool {
        let path = format!(r"\\.\pipe\{}", name(qualifier));
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1500) {
            if let Ok(mut pipe) = File::options().write(true).open(&path) {
                return pipe.write_all(b"SHOW\r\n").is_ok();
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// Calls `on_show`, on another thread, whenever a second copy was started.
    pub fn listen(&self, on_show: impl Fn() + Send + 'static) {
        let name = HSTRING::from(format!(r"\\.\pipe\{}", self.pipe));
        thread::spawn(move || {
            loop {
                match receive(&name) {
                    Some(line) if line.trim_end() == "SHOW" => on_show(),
                    Some(_) => {}
                    // Something is wrong with the pipe. Do not use a whole processor core for it.
                    None => thread::sleep(Duration::from_secs(1)),
                }
            }
        });
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: this thread owns the mutex, and the handle is not used afterwards.
        unsafe {
            let _ = ReleaseMutex(self.mutex);
            let _ = CloseHandle(self.mutex);
        }
    }
}

/// Waits for one connection and reads its first line.
fn receive(name: &HSTRING) -> Option<String> {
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
        if let Err(error) = ConnectNamedPipe(pipe, None)
            && error.code() != ERROR_PIPE_CONNECTED.to_hresult()
        {
            return None;
        }
        file
    };
    let mut line = String::new();
    // A line that is too long or not text is ignored.
    let _ = BufReader::new(file.take(256)).read_line(&mut line);
    Some(line)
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
        for _ in 0..3 {
            assert!(SingleInstance::signal(Some(&qualifier)));
            receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        drop(first);
        assert!(SingleInstance::acquire(Some(&qualifier)).is_some());
    }

    #[test]
    fn the_user_is_identified() {
        assert!(user_id().starts_with("S-1-"), "{}", user_id());
        assert_eq!(name(None).len(), "CloudflareR2Uploader.".len() + 24);
        assert_eq!(name(Some("x")).len(), name(None).len() + 13);
    }
}
