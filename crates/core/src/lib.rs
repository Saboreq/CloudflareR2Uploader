//! Models, data files and rules of Cloudflare R2 Uploader.
//!
//! Every file format here is shared with the 1.x .NET app: users upgrade in place, and may go back.

pub mod activity;
pub mod atomic_file;
pub mod browser;
pub mod bulk;
pub mod credentials;
pub mod format;
pub mod logging;
pub mod manifest;
pub mod mime;
pub mod multipart;
pub mod object_key;
pub mod paths;
pub mod progress;
pub mod settings;
pub mod text;
pub mod time;
pub mod upload_state;
pub mod version;
