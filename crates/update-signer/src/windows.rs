//! The signing key and the version data of a program, both read by Windows.

use std::{ffi::c_void, path::Path, ptr};

use sha2::{Digest, Sha256};
use uploader_core::manifest;
use windows::{
    Win32::{
        Security::Cryptography::{
            BCRYPT_PSS_PADDING_INFO, BCRYPT_RSAKEY_BLOB, BCRYPT_RSAPUBLIC_BLOB,
            BCRYPT_SHA256_ALGORITHM, CERT_CONTEXT, CERT_NCRYPT_KEY_HANDLE_PROP_ID,
            CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG, CRYPT_ACQUIRE_SILENT_FLAG, CRYPT_INTEGER_BLOB,
            CertCloseStore, CertEnumCertificatesInStore, CertFreeCertificateContext,
            CertGetCertificateContextProperty, CryptAcquireCertificatePrivateKey, HCERTSTORE,
            HCRYPTPROV_OR_NCRYPT_KEY_HANDLE, NCRYPT_ALGORITHM_GROUP_PROPERTY, NCRYPT_FLAGS,
            NCRYPT_KEY_HANDLE, NCRYPT_PAD_PSS_FLAG, NCRYPT_SILENT_FLAG, NCryptExportKey,
            NCryptFreeObject, NCryptGetProperty, NCryptSignHash, PFXImportCertStore,
            PKCS12_ALWAYS_CNG_KSP, PKCS12_NO_PERSIST_KEY,
        },
        Storage::FileSystem::{
            GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
        },
    },
    core::{BOOL, HSTRING, PCWSTR, w},
};
use zeroize::Zeroizing;

use crate::command::{Error, Result};

const MIN_BITS: usize = 2048;

/// An RSA key of at least 2048 bits that is only in memory.
pub struct PrivateKey {
    handle: NCRYPT_KEY_HANDLE,
    /// Windows may give out the key of the certificate itself, which must stay open and not be freed twice.
    is_owned: bool,
    certificate: *const CERT_CONTEXT,
    store: HCERTSTORE,
}

impl Drop for PrivateKey {
    fn drop(&mut self) {
        // SAFETY: everything here was opened in `load`, and nothing is used afterwards.
        unsafe {
            if self.is_owned && self.handle.0 != 0 {
                let _ = NCryptFreeObject(self.handle.into());
            }
            if !self.certificate.is_null() {
                let _ = CertFreeCertificateContext(Some(self.certificate));
            }
            let _ = CertCloseStore(Some(self.store), 0);
        }
    }
}

impl PrivateKey {
    /// Reads a PFX file without saving its key on this PC.
    pub fn load(pfx: &[u8], password: &str) -> Result<Self> {
        let mut wide = Zeroizing::new(Vec::with_capacity(password.len() + 1));
        wide.extend(password.encode_utf16());
        wide.push(0);
        let blob = CRYPT_INTEGER_BLOB {
            cbData: pfx.len() as u32,
            pbData: pfx.as_ptr().cast_mut(),
        };
        // SAFETY: the file and the password outlive the call.
        let store = unsafe {
            PFXImportCertStore(
                &blob,
                PCWSTR(wide.as_ptr()),
                PKCS12_NO_PERSIST_KEY | PKCS12_ALWAYS_CNG_KSP,
            )
        }
        .map_err(|_| {
            Error::text("The password-protected signing certificate could not be loaded.")
        })?;
        let mut key = Self {
            handle: NCRYPT_KEY_HANDLE(0),
            is_owned: false,
            certificate: ptr::null(),
            store,
        };
        loop {
            // SAFETY: this frees the certificate that is passed in, and `key` holds the next one instead.
            key.certificate =
                unsafe { CertEnumCertificatesInStore(key.store, Some(key.certificate)) };
            if key.certificate.is_null() {
                return Err(no_key());
            }
            if key.open() {
                break;
            }
        }
        if key.algorithm().as_deref() != Some("RSA") {
            return Err(no_key());
        }
        let (modulus, _) = key.public_numbers()?;
        if modulus.len() * 8 < MIN_BITS {
            return Err(Error::text(
                "The signing certificate RSA private key must be at least 2048 bits.",
            ));
        }
        Ok(key)
    }

    /// Finds the private key of the current certificate.
    fn open(&mut self) -> bool {
        let mut handle = 0usize;
        let mut size = size_of::<usize>() as u32;
        // SAFETY: the property is a handle, which the certificate keeps.
        let is_attached = unsafe {
            CertGetCertificateContextProperty(
                self.certificate,
                CERT_NCRYPT_KEY_HANDLE_PROP_ID,
                Some((&raw mut handle).cast()),
                &mut size,
            )
        }
        .is_ok();
        if is_attached && handle != 0 {
            self.handle = NCRYPT_KEY_HANDLE(handle);
            self.is_owned = false;
            return true;
        }
        let mut handle = HCRYPTPROV_OR_NCRYPT_KEY_HANDLE::default();
        let mut must_free = BOOL::default();
        // SAFETY: all results are variables of the right type.
        let is_found = unsafe {
            CryptAcquireCertificatePrivateKey(
                self.certificate,
                CRYPT_ACQUIRE_ONLY_NCRYPT_KEY_FLAG | CRYPT_ACQUIRE_SILENT_FLAG,
                None,
                &mut handle,
                None,
                Some(&mut must_free),
            )
        }
        .is_ok();
        self.handle = NCRYPT_KEY_HANDLE(handle.0);
        self.is_owned = must_free.as_bool();
        is_found
    }

    fn algorithm(&self) -> Option<String> {
        let mut bytes = [0; 64];
        let mut size = 0;
        // SAFETY: the buffer is as long as it says.
        unsafe {
            NCryptGetProperty(
                self.handle.into(),
                NCRYPT_ALGORITHM_GROUP_PROPERTY,
                Some(&mut bytes),
                &mut size,
                Default::default(),
            )
        }
        .ok()?;
        Some(text(bytes.get(..size as usize)?))
    }

    /// The modulus and the exponent, without zeros at the start.
    fn public_numbers(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        let mut blob = vec![0; 16 * 1024];
        let mut size = 0;
        // SAFETY: the buffer is as long as it says.
        unsafe {
            NCryptExportKey(
                self.handle,
                None,
                BCRYPT_RSAPUBLIC_BLOB,
                None,
                Some(&mut blob),
                &mut size,
                NCRYPT_SILENT_FLAG,
            )
        }
        .map_err(|_| Error::Cryptography)?;
        // The header has six 32-bit numbers. The third is the length of the exponent, the fourth that of
        // the modulus, and both follow in this order.
        let number = |index: usize| {
            let bytes = blob.get(index * 4..index * 4 + 4)?.try_into().ok()?;
            Some(u32::from_le_bytes(bytes) as usize)
        };
        let split = || {
            let start = size_of::<BCRYPT_RSAKEY_BLOB>();
            let middle = start + number(2)?;
            let exponent = blob.get(start..middle)?.to_vec();
            Some((blob.get(middle..middle + number(3)?)?.to_vec(), exponent))
        };
        split().ok_or(Error::Cryptography)
    }

    /// The form that a release contains.
    pub fn public_key(&self) -> Result<String> {
        let (modulus, exponent) = self.public_numbers()?;
        Ok(manifest::encode_base64(&public_key_info(
            &modulus, &exponent,
        )))
    }

    /// Signs with PSS, SHA-256 and a salt of the same length.
    pub fn sign(&self, payload: &[u8]) -> Result<Vec<u8>> {
        let hash = Sha256::digest(payload);
        let padding = BCRYPT_PSS_PADDING_INFO {
            pszAlgId: BCRYPT_SHA256_ALGORITHM,
            cbSalt: hash.len() as u32,
        };
        let mut signature = vec![0; 4096];
        let mut size = 0;
        // SAFETY: `padding` matches the flag, and everything outlives the call.
        unsafe {
            NCryptSignHash(
                self.handle,
                Some((&raw const padding).cast::<c_void>()),
                &hash,
                Some(&mut signature),
                &mut size,
                NCRYPT_FLAGS(NCRYPT_PAD_PSS_FLAG.0 | NCRYPT_SILENT_FLAG.0),
            )
        }
        .map_err(|_| Error::Cryptography)?;
        signature.truncate(size as usize);
        Ok(signature)
    }
}

fn no_key() -> Error {
    Error::text("The signing certificate must contain an RSA private key.")
}

/// UTF-16 up to the first zero.
fn text(bytes: &[u8]) -> String {
    let units = bytes.as_chunks::<2>().0.iter();
    let units = units.map(|unit| u16::from_le_bytes(*unit));
    String::from_utf16_lossy(&units.take_while(|unit| *unit != 0).collect::<Vec<_>>())
}

/// A `SubjectPublicKeyInfo` in DER.
fn public_key_info(modulus: &[u8], exponent: &[u8]) -> Vec<u8> {
    /// The object identifier of `rsaEncryption`, and no parameters.
    const ALGORITHM: [u8; 13] = [
        0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01, 0x05, 0x00,
    ];
    let sequence = |parts: &[Vec<u8>]| der(0x30, &parts.concat());
    let numbers = sequence(&[integer(modulus), integer(exponent)]);
    // The first byte of a bit string is the number of unused bits.
    let bits = der(0x03, &[&[0], numbers.as_slice()].concat());
    sequence(&[der(0x30, &ALGORITHM), bits])
}

fn integer(number: &[u8]) -> Vec<u8> {
    let start = number.iter().position(|byte| *byte != 0);
    let number = &number[start.unwrap_or(number.len())..];
    // The first bit would mean that the number is negative.
    let zero: &[u8] = if number.first().is_none_or(|byte| byte & 0x80 != 0) {
        &[0]
    } else {
        &[]
    };
    der(0x02, &[zero, number].concat())
}

fn der(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut bytes = vec![tag];
    let length = contents.len();
    if length < 0x80 {
        bytes.push(length as u8);
    } else {
        let digits = length.to_be_bytes();
        let start = digits.iter().position(|byte| *byte != 0).unwrap_or(0);
        bytes.push(0x80 | (digits.len() - start) as u8);
        bytes.extend_from_slice(&digits[start..]);
    }
    bytes.extend_from_slice(contents);
    bytes
}

pub struct FileVersion {
    pub numbers: [u16; 4],
    pub product_name: String,
    pub description: String,
}

/// The version data that File Explorer shows as "Details".
pub fn file_version(path: &Path) -> Option<FileVersion> {
    let path = HSTRING::from(path.as_os_str());
    // SAFETY: the buffer is as long as Windows asked for.
    let data = unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        let mut data = vec![0u8; size as usize];
        if size == 0 {
            return None;
        }
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).ok()?;
        data
    };
    let fixed = query(&data, w!("\\"))?;
    if fixed.len() < size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }
    let number = |index: usize| {
        let bytes = fixed[index * 4..index * 4 + 4].try_into().ok()?;
        Some(u32::from_le_bytes(bytes))
    };
    let (high, low) = (number(2)?, number(3)?);
    let translation = query(&data, w!("\\VarFileInfo\\Translation"))
        .filter(|bytes| bytes.len() >= 4)
        .map(|bytes| {
            let part = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
            format!("{:04X}{:04X}", part(0), part(2))
        });
    // The other places are those where .NET looks too.
    let places: Vec<String> = translation
        .into_iter()
        .chain(["040904B0", "040904E4", "04090000"].map(str::to_owned))
        .collect();
    let value = |name: &str| {
        let found = places.iter().find_map(|place| {
            let path = HSTRING::from(format!("\\StringFileInfo\\{place}\\{name}"));
            let bytes = query(&data, PCWSTR(path.as_ptr()))?;
            let text = text(bytes);
            (!text.is_empty()).then_some(text)
        });
        found.unwrap_or_default()
    };
    Some(FileVersion {
        numbers: [
            (high >> 16) as u16,
            high as u16,
            (low >> 16) as u16,
            low as u16,
        ],
        product_name: value("ProductName"),
        description: value("FileDescription"),
    })
}

/// One value of the version data, as bytes. Texts are twice as long as Windows says.
fn query(data: &[u8], name: PCWSTR) -> Option<&[u8]> {
    let mut value: *mut c_void = ptr::null_mut();
    let mut length = 0;
    // SAFETY: Windows only reads the data. The result is checked against its bounds below.
    let is_found =
        unsafe { VerQueryValueW(data.as_ptr().cast(), name, &mut value, &mut length) }.as_bool();
    let start = (value as usize).checked_sub(data.as_ptr() as usize)?;
    if !is_found || length == 0 {
        return None;
    }
    // SAFETY: `name` ends with a zero.
    let is_text =
        unsafe { name.to_string() }.is_ok_and(|name| name.starts_with("\\StringFileInfo"));
    let length = length as usize * if is_text { 2 } else { 1 };
    data.get(start..(start + length).min(data.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key of 3072 bits in the form .NET writes.
    const KEY: &str = include_str!("../../core/tests/fixtures/manifest-public-key.txt");

    #[test]
    fn a_public_key_is_written_like_dotnet_does() {
        let der = manifest::decode_base64(KEY).unwrap();
        // The modulus of 384 bytes is followed by the exponent 65537 as 02 03 01 00 01.
        let modulus = &der[der.len() - 5 - 384..der.len() - 5];
        assert_eq!(public_key_info(modulus, &[1, 0, 1]), der);
        assert_eq!(
            public_key_info(&[&[0], modulus].concat(), &[0, 1, 0, 1]),
            der
        );
    }

    #[test]
    fn version_data_is_read() {
        let system = std::env::var_os("SystemRoot").unwrap();
        let version = file_version(&Path::new(&system).join("System32/kernel32.dll")).unwrap();
        assert!(version.numbers[0] >= 6, "{:?}", version.numbers);
        assert!(!version.product_name.is_empty() && !version.description.is_empty());
        assert!(file_version(Path::new("C:/missing.exe")).is_none());
    }
}
