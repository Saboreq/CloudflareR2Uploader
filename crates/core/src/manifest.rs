//! The signed update manifest. The format is fixed, because released 1.x versions read and write it.
//!
//! Checking the signature itself needs Windows and lives in the platform crate.

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::{text, time, version::SemanticVersion};

pub const ALGORITHM: &str = "RSA-PSS-SHA256";
pub const MAX_INSTALLER_BYTES: i64 = 256 * 1024 * 1024;

const PAYLOAD_MAGIC: &str = "CloudflareR2Uploader.UpdateManifest.v1";
const MAX_NOTES: usize = 8000;
const MAX_VERSION: usize = 128;
const MAX_URL: usize = 4096;
const MAX_ENCODED: usize = 16 * 1024;

/// Every field is required, and unknown or repeated ones are errors.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: i32,
    pub version: String,
    pub installer_url: String,
    pub sha256: String,
    pub size_bytes: i64,
    #[serde(serialize_with = "write_time", deserialize_with = "read_time")]
    pub published_utc: DateTime<Utc>,
    pub notes: String,
    pub signature_algorithm: String,
    pub signature: String,
}

/// Where a build looks for updates. An installed file next to the program holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateSource {
    pub manifest_url: String,
    pub manifest_public_key: String,
}

fn write_time<S: Serializer>(value: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&time::format_utc(*value))
}

fn read_time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DateTime<Utc>, D::Error> {
    let text = String::deserialize(deserializer)?;
    // The offset is required here, so the moment is never a guess.
    if DateTime::parse_from_rfc3339(&text).is_err() {
        return Err(de::Error::custom("the publication time is invalid"));
    }
    time::parse_utc(&text).ok_or_else(|| de::Error::custom("the publication time is invalid"))
}

impl Manifest {
    pub fn parse(json: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(json)
    }

    /// Checks everything but the signature.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema_version != 1 {
            return Err("The update manifest schema is not supported.");
        }
        if !is_valid_version(&self.version) {
            return Err("The update manifest version is invalid.");
        }
        if !is_https_url(&self.installer_url) {
            return Err("The installer must use an absolute HTTPS URL.");
        }
        if !(1..=MAX_INSTALLER_BYTES).contains(&self.size_bytes) {
            return Err("The installer size is outside the supported range.");
        }
        let is_hash_digit = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if self.sha256.len() != 64 || !self.sha256.bytes().all(is_hash_digit) {
            return Err("The update manifest SHA-256 is invalid.");
        }
        if self.published_utc < DateTime::UNIX_EPOCH {
            return Err("The update manifest publication timestamp is invalid.");
        }
        if self.notes.chars().count() > MAX_NOTES {
            return Err("The update manifest release notes are invalid.");
        }
        Ok(())
    }

    /// The signed bytes: each field in the form of .NET's `BinaryWriter`.
    pub fn payload(&self) -> Result<Vec<u8>, &'static str> {
        self.validate()?;
        let mut bytes = Vec::new();
        write_text(&mut bytes, PAYLOAD_MAGIC);
        bytes.extend_from_slice(&self.schema_version.to_le_bytes());
        write_text(&mut bytes, &self.version);
        write_text(&mut bytes, &self.installer_url);
        write_text(&mut bytes, &self.sha256);
        bytes.extend_from_slice(&self.size_bytes.to_le_bytes());
        bytes.extend_from_slice(&time::dotnet_ticks(self.published_utc).to_le_bytes());
        write_text(&mut bytes, &self.notes);
        Ok(bytes)
    }

    /// The signature bytes, if the algorithm is the expected one.
    pub fn signature_bytes(&self) -> Option<Vec<u8>> {
        (self.signature_algorithm == ALGORITHM)
            .then(|| decode_base64(&self.signature))
            .flatten()
    }
}

/// A length in groups of seven bits, then UTF-8.
fn write_text(bytes: &mut Vec<u8>, text: &str) {
    let mut length = text.len();
    while length >= 0x80 {
        bytes.push(length as u8 | 0x80);
        length >>= 7;
    }
    bytes.push(length as u8);
    bytes.extend_from_slice(text.as_bytes());
}

pub fn is_valid_version(version: &str) -> bool {
    version.len() <= MAX_VERSION
        && !version.contains('+')
        && SemanticVersion::parse(version).is_some()
}

/// Accepts only absolute HTTPS addresses without a user name or fragment.
pub fn is_https_url(value: &str) -> bool {
    text::utf16_len(value) <= MAX_URL
        && !value.contains(|c: char| c.is_whitespace() || c.is_control())
        && value
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        && url::Url::parse(value).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str().is_some_and(|host| !host.is_empty())
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        })
}

/// Decodes base64 and rejects any spelling but the standard one.
pub fn decode_base64(value: &str) -> Option<Vec<u8>> {
    if value.is_empty() || value.len() > MAX_ENCODED {
        return None;
    }
    let bytes = STANDARD.decode(value).ok()?;
    (STANDARD.encode(&bytes) == value).then_some(bytes)
}

pub fn encode_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            schema_version: 1,
            version: "2.0.0-rc.1".to_owned(),
            installer_url: "https://updates.example.com/setup.exe".to_owned(),
            sha256: "0123456789abcdef".repeat(4),
            size_bytes: 5,
            published_utc: time::parse_utc("2026-08-04T13:15:04Z").unwrap(),
            notes: "Notes".to_owned(),
            signature_algorithm: ALGORITHM.to_owned(),
            signature: "AAAA".to_owned(),
        }
    }

    #[test]
    fn a_good_manifest_round_trips() {
        let json = serde_json::to_vec(&manifest()).unwrap();
        let parsed = Manifest::parse(&json).unwrap();
        assert_eq!(parsed, manifest());
        assert_eq!(parsed.validate(), Ok(()));
    }

    #[test]
    fn json_must_have_exactly_the_known_fields() {
        let good = serde_json::to_string(&manifest()).unwrap();
        for bad in [
            good.replace("\"notes\":\"Notes\",", ""),
            good.replace("\"notes\":", "\"extra\":1,\"notes\":"),
            good.replace("\"notes\":", "\"notes\":\"\",\"notes\":"),
            good.replace("\"notes\":", "\"Notes\":"),
            good.replace("\"Notes\"", "null"),
            good.replace("04.0000000Z", "04"),
            format!("{good} x"),
            format!("[{good}]"),
        ] {
            assert_ne!(bad, good);
            assert!(Manifest::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn invalid_values_are_rejected() {
        let changes: [fn(&mut Manifest); 13] = [
            |m| m.schema_version = 2,
            |m| m.version = "1.0".to_owned(),
            |m| m.version = "1.0.0+build".to_owned(),
            |m| m.installer_url = "http://example.com/a".to_owned(),
            |m| m.installer_url = "https://user@example.com/a".to_owned(),
            |m| m.installer_url = "https://example.com/a#b".to_owned(),
            |m| m.installer_url = " https://example.com/a".to_owned(),
            |m| m.sha256 = m.sha256.to_uppercase(),
            |m| m.sha256.truncate(63),
            |m| m.size_bytes = 0,
            |m| m.size_bytes = MAX_INSTALLER_BYTES + 1,
            |m| m.published_utc = DateTime::UNIX_EPOCH - chrono::TimeDelta::seconds(1),
            |m| m.notes = "😀".repeat(8001),
        ];
        for (index, change) in changes.iter().enumerate() {
            let mut manifest = manifest();
            change(&mut manifest);
            assert!(manifest.validate().is_err(), "change {index}");
            assert!(manifest.payload().is_err());
        }
        let mut longest = manifest();
        longest.notes = "😀".repeat(8000);
        assert_eq!(longest.validate(), Ok(()));
    }

    #[test]
    fn base64_must_be_canonical() {
        assert_eq!(decode_base64("AQI="), Some(vec![1, 2]));
        for bad in ["", "AQI", "AQJ=", "AQI=\n", " AQI="] {
            assert_eq!(decode_base64(bad), None, "{bad:?}");
        }
    }
}
