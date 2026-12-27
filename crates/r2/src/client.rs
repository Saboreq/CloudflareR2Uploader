//! The connection to one bucket.

use std::{sync::Arc, time::Duration};

use aws_sdk_s3::{
    Client, Config,
    config::{
        BehaviorVersion, Region, RequestChecksumCalculation, ResponseChecksumValidation,
        StalledStreamProtectionConfig, retry::RetryConfig, timeout::TimeoutConfig,
    },
};
use tokio_util::sync::CancellationToken;
use uploader_core::{
    credentials::Credentials,
    logging::Log,
    settings::{BucketProfile, Settings},
};
use url::Url;

use crate::{
    error::{Error, Result},
    proxy,
    retry::retry,
};

/// One bucket with its credentials and the settings that apply to requests. Cheap to clone.
#[derive(Clone)]
pub struct Connection {
    pub(crate) client: Client,
    pub(crate) log: Arc<Log>,
    pub(crate) attempts: u32,
    pub(crate) part_size: u64,
    bucket: Arc<str>,
    public_base_url: Arc<str>,
    host: Arc<str>,
}

/// Checks a profile without contacting the bucket. The error text is for the user.
pub fn validate(profile: &BucketProfile, credentials: &Credentials) -> Result<Url> {
    let missing = |text: &str| Err(Error::invalid(text));
    let Some(service_url) = profile.service_url() else {
        return missing("Enter the Cloudflare Account ID, or a custom endpoint instead.");
    };
    if profile.bucket_name.trim().is_empty() {
        return missing("Enter the name of the R2 bucket.");
    }
    if credentials.access_key_id.trim().is_empty() {
        return missing("Enter the Access Key ID from the S3 credentials of the R2 API token.");
    }
    if credentials.secret_access_key.trim().is_empty() {
        return missing("Enter the Secret Access Key shown when the R2 API token was created.");
    }
    let url = Url::parse(&service_url)
        .ok()
        .filter(|url| url.host_str().is_some_and(|host| !host.is_empty()));
    let Some(url) = url else {
        return missing(
            "The endpoint is not a valid address. Check the Account ID or the custom endpoint.",
        );
    };
    if !is_secure(&url) {
        return missing(
            "The endpoint must use HTTPS. The contents of uploads are not signed, so they are only safe over an encrypted connection.",
        );
    }
    Ok(url)
}

fn is_secure(url: &Url) -> bool {
    #[cfg(any(test, feature = "test-build"))]
    if url.scheme() == "http" && url.host_str() == Some("127.0.0.1") {
        return true;
    }
    url.scheme() == "https"
}

impl Connection {
    /// `find_proxy` returns the address of the proxy for an address, or nothing for a direct connection. It
    /// runs before each request on a thread that may block.
    pub fn new(
        profile: &BucketProfile,
        credentials: &Credentials,
        settings: &Settings,
        log: Arc<Log>,
        find_proxy: impl Fn(&Url) -> Option<String> + Send + Sync + 'static,
    ) -> Result<Self> {
        let url = validate(profile, credentials)?;
        let timeouts = TimeoutConfig::builder()
            .connect_timeout(Duration::from_secs(15))
            .operation_attempt_timeout(Duration::from_secs(20 * 60))
            .build();
        // Ends transfers whose connection died without notice.
        let stalled = StalledStreamProtectionConfig::enabled()
            .grace_period(Duration::from_secs(60))
            .build();
        let config = Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .http_client(proxy::http_client(find_proxy))
            .region(Region::new("auto"))
            .endpoint_url(url.as_str().trim_end_matches('/'))
            .credentials_provider(aws_sdk_s3::config::Credentials::new(
                credentials.access_key_id.trim(),
                credentials.secret_access_key.trim(),
                None,
                None,
                "settings",
            ))
            .force_path_style(true)
            // This app repeats requests itself, because it also reports it.
            .retry_config(RetryConfig::disabled())
            .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
            .response_checksum_validation(ResponseChecksumValidation::WhenRequired)
            .timeout_config(timeouts)
            .stalled_stream_protection(stalled)
            .build();
        Ok(Self {
            client: Client::from_conf(config),
            log,
            attempts: settings.retry_attempts.max(1) as u32,
            part_size: settings.part_size(),
            bucket: profile.bucket_name.trim().into(),
            public_base_url: profile.public_base_url.as_str().into(),
            host: url.host_str().unwrap_or_default().into(),
        })
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn public_url(&self, key: &str) -> Option<String> {
        uploader_core::object_key::public_url(&self.public_base_url, key)
    }

    /// Repeats a request that failed for a temporary reason.
    pub(crate) async fn retry<T, F>(
        &self,
        operation: &str,
        cancel: &CancellationToken,
        request: impl FnMut() -> F,
    ) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        retry(operation, self.attempts, &self.log, cancel, || {}, request).await
    }
}
