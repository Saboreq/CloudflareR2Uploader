//! Everything Cloudflare R2 Uploader does with a bucket. No user interface.

mod body;
pub mod browse;
pub mod client;
pub mod download;
pub mod error;
pub mod links;
pub mod operations;
pub mod preview;
mod proxy;
pub mod queue;
mod retry;
#[cfg(test)]
mod tests;
pub mod upload;

pub use client::Connection;
pub use error::Error;
pub use tokio_util::sync::CancellationToken;
