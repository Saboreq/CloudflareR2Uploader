pub mod clipboard;
mod credential_file;
pub mod dialogs;
#[cfg(feature = "test-build")]
pub mod drag_source;
pub mod drop_target;
mod folders;
pub mod installer;
mod instance;
mod limits;
pub mod locale;
#[cfg(feature = "test-build")]
pub mod memory;
pub mod notifications;
pub mod pdf;
pub(crate) mod proxy;
pub mod shell;
pub mod signature;
pub mod startup;
pub mod window;

pub use credential_file::CredentialFile;
pub use folders::app_paths;
pub use instance::SingleInstance;
pub use limits::limit_memory;
