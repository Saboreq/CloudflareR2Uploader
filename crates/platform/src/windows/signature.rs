//! Checks the signature of the update manifest with the cryptography that is part of Windows.

use std::{ffi::c_void, ptr};

use sha2::{Digest, Sha256};
use uploader_core::manifest::{self, Manifest};
use windows::{
    Win32::{
        Foundation::HLOCAL,
        Security::Cryptography::{
            BCRYPT_KEY_HANDLE, BCRYPT_KEY_LENGTH, BCRYPT_PAD_PSS, BCRYPT_PSS_PADDING_INFO,
            BCRYPT_SHA256_ALGORITHM, BCryptDestroyKey, BCryptGetProperty, BCryptVerifySignature,
            CERT_PUBLIC_KEY_INFO, CRYPT_DECODE_ALLOC_FLAG, CRYPT_IMPORT_PUBLIC_KEY_FLAGS,
            CryptDecodeObjectEx, CryptImportPublicKeyInfoEx2, X509_ASN_ENCODING,
            X509_PUBLIC_KEY_INFO,
        },
    },
    core::Owned,
};

const MIN_KEY_BITS: u32 = 2048;
/// OID of `rsaEncryption`.
const RSA: &[u8] = b"1.2.840.113549.1.1.1";

/// An RSA public key of at least 2048 bits.
struct PublicKey {
    handle: BCRYPT_KEY_HANDLE,
    bits: u32,
}

impl Drop for PublicKey {
    fn drop(&mut self) {
        // SAFETY: the handle was created in `import` and is not used afterwards.
        let _ = unsafe { BCryptDestroyKey(self.handle) };
    }
}

/// Reads a base64 `SubjectPublicKeyInfo`.
fn import(encoded: &str) -> Option<PublicKey> {
    let der = manifest::decode_base64(encoded)?;
    if der_length(&der)? != der.len() {
        return None;
    }
    let mut info: *mut CERT_PUBLIC_KEY_INFO = ptr::null_mut();
    let mut size = 0;
    let mut handle = BCRYPT_KEY_HANDLE::default();
    // SAFETY: Windows allocates `info`, and `_info` frees it after the last use.
    unsafe {
        CryptDecodeObjectEx(
            X509_ASN_ENCODING,
            X509_PUBLIC_KEY_INFO,
            &der,
            CRYPT_DECODE_ALLOC_FLAG,
            None,
            Some((&raw mut info).cast::<c_void>()),
            &mut size,
        )
        .ok()?;
        let _info = Owned::new(HLOCAL(info.cast()));
        if (*info).Algorithm.pszObjId.as_bytes() != RSA {
            return None;
        }
        CryptImportPublicKeyInfoEx2(
            X509_ASN_ENCODING,
            info,
            CRYPT_IMPORT_PUBLIC_KEY_FLAGS(0),
            None,
            &mut handle,
        )
        .ok()?;
    }
    let mut key = PublicKey { handle, bits: 0 };
    let mut bits = [0; 4];
    let mut written = 0;
    // SAFETY: the property is a 32-bit number.
    unsafe {
        BCryptGetProperty(
            handle.into(),
            BCRYPT_KEY_LENGTH,
            Some(&mut bits),
            &mut written,
            0,
        )
    }
    .ok()
    .ok()?;
    key.bits = u32::from_le_bytes(bits);
    (key.bits >= MIN_KEY_BITS).then_some(key)
}

/// The full length of the outer DER element, to detect trailing data.
fn der_length(der: &[u8]) -> Option<usize> {
    let first = usize::from(*der.get(1)?);
    if first < 0x80 {
        return Some(2 + first);
    }
    let count = first & 0x7F;
    let digits = der.get(2..2 + count).filter(|_| (1..=4).contains(&count))?;
    let length = digits
        .iter()
        .fold(0, |sum, digit| sum << 8 | usize::from(*digit));
    Some(2 + count + length)
}

pub fn is_valid_public_key(encoded: &str) -> bool {
    import(encoded).is_some()
}

/// True only if the manifest is well formed and was signed with the private half of `public_key`.
pub fn verify(manifest: &Manifest, public_key: &str) -> bool {
    let (Ok(payload), Some(signature), Some(key)) = (
        manifest.payload(),
        manifest.signature_bytes(),
        import(public_key),
    ) else {
        return false;
    };
    if signature.len() != key.bits.div_ceil(8) as usize {
        return false;
    }
    let hash = Sha256::digest(&payload);
    let padding = BCRYPT_PSS_PADDING_INFO {
        pszAlgId: BCRYPT_SHA256_ALGORITHM,
        cbSalt: hash.len() as u32,
    };
    // SAFETY: `padding` matches the flag and outlives the call.
    unsafe {
        BCryptVerifySignature(
            key.handle,
            Some((&raw const padding).cast()),
            &hash,
            &signature,
            BCRYPT_PAD_PSS,
        )
    }
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &[u8] = include_bytes!("../../../core/tests/fixtures/manifest.json");
    const KEY: &str = include_str!("../../../core/tests/fixtures/manifest-public-key.txt");

    fn manifest() -> Manifest {
        Manifest::parse(MANIFEST).unwrap()
    }

    #[test]
    fn a_manifest_signed_by_dotnet_is_accepted() {
        assert!(is_valid_public_key(KEY));
        assert!(verify(&manifest(), KEY));
    }

    #[test]
    fn every_change_breaks_the_signature() {
        let changes: [fn(&mut Manifest); 8] = [
            |m| m.version = "2.0.0".to_owned(),
            |m| m.installer_url.push('x'),
            |m| m.sha256 = "0".repeat(64),
            |m| m.size_bytes += 1,
            |m| m.published_utc += std::time::Duration::from_nanos(100),
            |m| m.notes.push(' '),
            |m| m.signature_algorithm = "RSA-SHA256".to_owned(),
            |m| {
                let mut signature = m.signature_bytes().unwrap();
                signature[0] ^= 1;
                m.signature = manifest::encode_base64(&signature);
            },
        ];
        for (index, change) in changes.iter().enumerate() {
            let mut manifest = manifest();
            change(&mut manifest);
            assert!(!verify(&manifest, KEY), "change {index}");
        }
    }

    #[test]
    fn other_keys_are_rejected() {
        let mut der = manifest::decode_base64(KEY).unwrap();
        der.push(0);
        let longer = manifest::encode_base64(&der);
        for key in ["", "AAAA", "not base64", &longer, &format!("{KEY}\n")] {
            assert!(!is_valid_public_key(key), "{key}");
            assert!(!verify(&manifest(), key));
        }
    }
}
