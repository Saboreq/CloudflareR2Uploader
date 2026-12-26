//! Sends part of a file while reporting progress.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};

use aws_sdk_s3::primitives::{ByteStream, SdkBody};
use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use tokio::sync::mpsc;

use crate::error::Error;

const CHUNK: usize = 128 * 1024;

/// Opens a file for reading. On Windows, other programs cannot change it meanwhile.
pub fn open(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
        options.share_mode((FILE_SHARE_READ | FILE_SHARE_DELETE).0);
    }
    options.open(path)
}

/// Keeps the first local error, because the HTTP layer would hide it behind a network error.
#[derive(Clone, Default)]
pub struct ReadError(Arc<Mutex<Option<io::Error>>>);

impl ReadError {
    /// The local error if there was one, else the given one.
    pub fn or(&self, other: Error) -> Error {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.take().map_or(other, Error::File)
    }

    fn set(&self, error: io::Error) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.get_or_insert(error);
    }
}

struct FileBody<F> {
    chunks: mpsc::Receiver<io::Result<Bytes>>,
    remaining: u64,
    sent: u64,
    on_progress: F,
}

/// Reads `length` bytes from `offset` on a separate thread, a few chunks ahead of the network.
/// `on_progress` gets the bytes handed over so far.
pub fn file_section(
    file: File,
    offset: u64,
    length: u64,
    errors: ReadError,
    on_progress: impl Fn(u64) + Send + Sync + Unpin + 'static,
) -> ByteStream {
    let (sender, chunks) = mpsc::channel(2);
    tokio::task::spawn_blocking(move || {
        if let Err(error) = read(file, offset, length, &sender) {
            let kind = error.kind();
            errors.set(error);
            let _ = sender.blocking_send(Err(kind.into()));
        }
    });
    let body = FileBody {
        chunks,
        remaining: length,
        sent: 0,
        on_progress,
    };
    ByteStream::new(SdkBody::from_body_1_x(body))
}

fn read(
    mut file: File,
    offset: u64,
    length: u64,
    sender: &mpsc::Sender<io::Result<Bytes>>,
) -> io::Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    let mut remaining = length;
    while remaining > 0 {
        let mut chunk = vec![0; CHUNK.min(remaining as usize)];
        file.read_exact(&mut chunk).map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "The file became smaller while it was being uploaded.",
                )
            } else {
                error
            }
        })?;
        remaining -= chunk.len() as u64;
        if sender.blocking_send(Ok(chunk.into())).is_err() {
            // The request ended early.
            return Ok(());
        }
    }
    Ok(())
}

impl<F: Fn(u64) + Unpin> Body for FileBody<F> {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let Some(chunk) = ready!(self.chunks.poll_recv(context)) else {
            return Poll::Ready(None);
        };
        Poll::Ready(Some(chunk.map(|chunk| {
            self.remaining -= chunk.len() as u64;
            self.sent += chunk.len() as u64;
            (self.on_progress)(self.sent);
            Frame::data(chunk)
        })))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}
