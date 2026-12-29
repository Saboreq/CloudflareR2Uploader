//! Credentials in memory, and their layout inside the encrypted `credentials.bin`.
//!
//! Encryption itself is a Windows feature and lives in the platform crate.

use std::fmt;

use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::text;

/// Extra input for the Windows encryption. Changing it would make saved credentials unreadable.
pub const ENTROPY: &[u8] = b"CloudflareR2Uploader.credentials.v1";

const SINGLE: &[u8] = b"R2CRED1";
const PROFILES: &[u8] = b"R2CRED2";
const MAX_PROFILES: usize = 256;
const MAX_FIELD: usize = 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
}

impl Credentials {
    pub fn new(access_key_id: impl Into<String>, secret_access_key: impl Into<String>) -> Self {
        Self {
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
        }
    }

    pub fn is_complete(&self) -> bool {
        !self.access_key_id.trim().is_empty() && !self.secret_access_key.trim().is_empty()
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown: String = self
            .access_key_id
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i < 4 && self.access_key_id.len() > 4 {
                    c
                } else {
                    '*'
                }
            })
            .collect();
        write!(f, "Credentials({shown}, <redacted>)")
    }
}

/// Credentials by bucket profile id. Ids are compared without case.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CredentialSet(Vec<(String, Credentials)>);

#[derive(Debug, PartialEq, Eq)]
pub struct Malformed;

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The credential file has an unexpected format.")
    }
}

impl std::error::Error for Malformed {}

impl CredentialSet {
    pub fn get(&self, profile_id: &str) -> Option<&Credentials> {
        self.0
            .iter()
            .find(|(id, _)| text::eq_ignore_case(id, profile_id))
            .map(|(_, credentials)| credentials)
    }

    pub fn set(&mut self, profile_id: &str, credentials: Credentials) {
        self.remove(profile_id);
        self.0.push((profile_id.to_owned(), credentials));
    }

    pub fn remove(&mut self, profile_id: &str) {
        self.0
            .retain(|(id, _)| !text::eq_ignore_case(id, profile_id));
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The bytes to encrypt. Incomplete entries are left out.
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        let entries: Vec<_> = self
            .0
            .iter()
            .filter(|(id, credentials)| !id.trim().is_empty() && credentials.is_complete())
            .take(MAX_PROFILES)
            .collect();
        // Reserved up front, because growing would leave copies of the secrets behind.
        let size: usize = entries
            .iter()
            .map(|(id, c)| 12 + id.len() + c.access_key_id.len() + c.secret_access_key.len())
            .sum();
        let mut bytes = Zeroizing::new(Vec::with_capacity(PROFILES.len() + 4 + size));
        bytes.extend_from_slice(PROFILES);
        bytes.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (id, credentials) in entries {
            for field in [
                id.trim(),
                &credentials.access_key_id,
                &credentials.secret_access_key,
            ] {
                bytes.extend_from_slice(&(field.len() as u32).to_le_bytes());
                bytes.extend_from_slice(field.as_bytes());
            }
        }
        bytes
    }

    /// Reads either layout. The older one holds a single entry, which goes to `single_profile_id`.
    pub fn decode(bytes: &[u8], single_profile_id: &str) -> Result<Self, Malformed> {
        let mut result = Self::default();
        if let Some(rest) = bytes.strip_prefix(SINGLE) {
            let mut reader = Reader(rest);
            let id_length = reader.length()?;
            let access_key_id = reader.text(id_length)?;
            let secret_length = reader.0.len();
            let credentials = Credentials::new(access_key_id, reader.text(secret_length)?);
            if credentials.is_complete() && !single_profile_id.trim().is_empty() {
                result.set(single_profile_id.trim(), credentials);
            }
            return Ok(result);
        }

        let mut reader = Reader(bytes.strip_prefix(PROFILES).ok_or(Malformed)?);
        let count = reader.length()?;
        if count > MAX_PROFILES {
            return Err(Malformed);
        }
        for _ in 0..count {
            let id = reader.field()?;
            let access_key_id = reader.field()?;
            let credentials = Credentials::new(access_key_id, reader.field()?);
            if id.trim().is_empty() || result.get(&id).is_some() {
                return Err(Malformed);
            }
            result.0.push((id, credentials));
        }
        if reader.0.is_empty() {
            Ok(result)
        } else {
            Err(Malformed)
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn length(&mut self) -> Result<usize, Malformed> {
        let (length, rest) = self.0.split_first_chunk::<4>().ok_or(Malformed)?;
        self.0 = rest;
        Ok(u32::from_le_bytes(*length) as usize)
    }

    fn text(&mut self, length: usize) -> Result<String, Malformed> {
        let (text, rest) = self.0.split_at_checked(length).ok_or(Malformed)?;
        self.0 = rest;
        str::from_utf8(text)
            .map(str::to_owned)
            .map_err(|_| Malformed)
    }

    fn field(&mut self) -> Result<String, Malformed> {
        let length = self.length()?;
        if length > MAX_FIELD {
            return Err(Malformed);
        }
        self.text(length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> CredentialSet {
        let mut set = CredentialSet::default();
        set.set("one", Credentials::new("id-1", "zażółć"));
        set.set("two", Credentials::new("id-2", "secret-2"));
        set
    }

    #[test]
    fn profiles_round_trip() {
        assert_eq!(CredentialSet::decode(&two().encode(), ""), Ok(two()));
        assert_eq!(two().get("ONE").unwrap().access_key_id, "id-1");
    }

    #[test]
    fn incomplete_entries_are_not_written() {
        let mut set = two();
        set.set("three", Credentials::new("id-3", " "));
        assert_eq!(CredentialSet::decode(&set.encode(), "").unwrap().len(), 2);
    }

    #[test]
    fn the_older_layout_goes_to_the_given_profile() {
        let set = CredentialSet::decode(b"R2CRED1\x02\0\0\0idsecret", "main").unwrap();
        assert_eq!(set.get("main"), Some(&Credentials::new("id", "secret")));
        assert!(
            CredentialSet::decode(b"R2CRED1\x02\0\0\0idsecret", "")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn damaged_data_is_rejected() {
        let good = two().encode();
        for length in 0..good.len() {
            assert!(
                CredentialSet::decode(&good[..length], "").is_err(),
                "{length}"
            );
        }
        let mut longer = good.to_vec();
        longer.push(0);
        assert!(CredentialSet::decode(&longer, "").is_err());
        assert!(CredentialSet::decode(b"R2CRED1\xFF\xFF\xFF\xFFid", "main").is_err());
        assert!(CredentialSet::decode(b"R2CRED2\xFF\xFF\xFF\x7F", "main").is_err());
    }

    #[test]
    fn debug_output_hides_secrets() {
        let text = format!("{:?}", Credentials::new("AKIA12345", "topsecret"));
        assert_eq!(text, "Credentials(AKIA*****, <redacted>)");
    }
}
