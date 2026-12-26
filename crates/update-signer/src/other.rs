//! Signing uses the cryptography that is part of Windows, so other systems can only check signatures.

use std::path::Path;

use crate::command::{Error, Result};

pub struct PrivateKey;

impl PrivateKey {
    pub fn load(_: &[u8], _: &str) -> Result<Self> {
        Err(Error::text("Signing needs Windows."))
    }

    pub fn public_key(&self) -> Result<String> {
        Err(Error::Cryptography)
    }

    pub fn sign(&self, _: &[u8]) -> Result<Vec<u8>> {
        Err(Error::Cryptography)
    }
}

pub struct FileVersion {
    pub numbers: [u16; 4],
    pub product_name: String,
    pub description: String,
}

pub fn file_version(_: &Path) -> Option<FileVersion> {
    None
}
