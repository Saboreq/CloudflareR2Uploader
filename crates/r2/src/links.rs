//! Temporary links.

use std::time::Duration;

use aws_sdk_s3::presigning::PresigningConfig;
use chrono::{DateTime, Utc};

use crate::{
    client::Connection,
    error::{Error, Result},
};

const LONGEST: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// A link that lets anyone download one object until it expires. It must never be logged.
pub struct TemporaryLink {
    pub url: String,
    pub expires: DateTime<Utc>,
}

impl Connection {
    /// Creates the link on this PC, without contacting the bucket.
    pub async fn temporary_link(&self, key: &str, valid_for: Duration) -> Result<TemporaryLink> {
        if key.is_empty() {
            return Err(Error::invalid("Select an object first."));
        }
        if valid_for < Duration::from_secs(1) || valid_for > LONGEST {
            return Err(Error::invalid(
                "A temporary link can be valid for up to seven days.",
            ));
        }
        let expires = Utc::now() + valid_for;
        let config =
            PresigningConfig::expires_in(valid_for).map_err(|e| Error::invalid(e.to_string()))?;
        let request = self.client.get_object().bucket(self.bucket()).key(key);
        let request = request.presigned(config).await?;
        Ok(TemporaryLink {
            url: request.uri().to_owned(),
            expires,
        })
    }
}
