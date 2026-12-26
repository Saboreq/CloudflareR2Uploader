//! Windows features. Everything here is empty on other systems, where only the shared logic is tested.
#![cfg(windows)]

pub mod credential_file;
pub mod folders;
pub mod signature;
