//! What can go wrong, whether trying again helps, and how to explain it.

use std::{error::Error as StdError, fmt, io};

use aws_sdk_s3::{
    config::http::HttpResponse,
    error::{ProvideErrorMetadata, SdkError},
    operation::RequestId,
};
use uploader_core::logging;

#[derive(Debug)]
pub enum Error {
    /// The user stopped it.
    Cancelled,
    /// R2 answered with an error.
    Service {
        status: u16,
        code: String,
        message: String,
        request_id: String,
    },
    /// The address could not be looked up.
    Dns(String),
    /// The secure connection was refused.
    Tls(String),
    Timeout(String),
    /// The connection failed or ended early.
    Network(String),
    /// The proxy could not be reached or refused the connection.
    Proxy(String),
    /// The proxy wants a name and password.
    ProxyLogin(String),
    /// A local file could not be read or written.
    File(io::Error),
    /// Something this app checks itself. The text is for the user.
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, Error>;

const PERMANENT: [&str; 23] = [
    "AccessDenied",
    "AccountProblem",
    "AllAccessDisabled",
    "CredentialsNotSupported",
    "InvalidAccessKeyId",
    "InvalidArgument",
    "InvalidBucketName",
    "InvalidObjectState",
    "InvalidRequest",
    "InvalidSecurity",
    "KeyTooLongError",
    "MethodNotAllowed",
    "NoSuchBucket",
    "NoSuchKey",
    "NotSignedUp",
    "SignatureDoesNotMatch",
    "TokenRefreshRequired",
    "UnauthorizedAccess",
    "EntityTooLarge",
    "EntityTooSmall",
    "InvalidPart",
    "InvalidPartOrder",
    "MalformedXML",
];

const TRANSIENT: [&str; 10] = [
    "InternalError",
    "RequestTimeout",
    "RequestTimeTooSkewed",
    "ServiceUnavailable",
    "SlowDown",
    "Throttling",
    "ThrottlingException",
    "TooManyRequests",
    "OperationAborted",
    "ExpiredToken",
];

impl Error {
    pub fn invalid(text: impl Into<String>) -> Self {
        Self::Invalid(text.into())
    }

    /// True if the same request may work a moment later.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Service { status, code, .. } => {
                let is = |list: &[&str]| list.iter().any(|known| known.eq_ignore_ascii_case(code));
                if is(&PERMANENT) {
                    false
                } else {
                    is(&TRANSIENT) || matches!(status, 408 | 429 | 500..)
                }
            }
            Self::Dns(_) | Self::Timeout(_) | Self::Network(_) | Self::Proxy(_) => true,
            Self::Cancelled | Self::Tls(_) | Self::ProxyLogin(_) | Self::Invalid(_) => false,
            // A locked file may become free, but a missing one does not come back.
            Self::File(error) => !matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::StorageFull
                    | io::ErrorKind::InvalidData
            ),
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            Self::Service { status, .. } => *status,
            _ => 0,
        }
    }

    pub fn code(&self) -> &str {
        match self {
            Self::Service { code, .. } => code,
            _ => "",
        }
    }

    /// True if an object, bucket or upload does not exist.
    pub fn is_not_found(&self) -> bool {
        self.status() == 404 || matches!(self.code(), "NoSuchKey" | "NotFound" | "NoSuchUpload")
    }

    /// A headline and what to do about it.
    pub fn explain(&self) -> Explanation {
        let (headline, detail) = match self {
            Self::Cancelled => ("Cancelled", "The operation was cancelled.".to_owned()),
            Self::Service { status, code, .. } => explain_service(*status, code),
            Self::Dns(_) => (
                "The R2 endpoint could not be found",
                "The address lookup failed. Check the network connection and that the Account ID is correct."
                    .to_owned(),
            ),
            Self::Tls(_) => (
                "The secure connection could not be established",
                "This is often caused by an intercepting proxy or antivirus TLS scanning. Check that this PC trusts Cloudflare's certificate."
                    .to_owned(),
            ),
            Self::Timeout(_) => (
                "The request to R2 timed out",
                "The network may be slow or unstable. Try again.".to_owned(),
            ),
            Self::Network(_) => (
                "The connection to R2 was lost",
                "Check the network connection, then try again.".to_owned(),
            ),
            Self::Proxy(_) => (
                "The connection through the proxy failed",
                "Check the proxy in the network settings of Windows, then try again.".to_owned(),
            ),
            Self::ProxyLogin(_) => (
                "The proxy asks for a password",
                "This app cannot sign in to it. Ask your network administrator to allow connections to Cloudflare R2 without a password."
                    .to_owned(),
            ),
            Self::File(error) => match error.kind() {
                io::ErrorKind::NotFound => (
                    "The file was not found",
                    "It may have been moved, renamed or deleted.".to_owned(),
                ),
                io::ErrorKind::PermissionDenied => (
                    "Windows denied access to the file",
                    "Check its permissions, or whether another program has it open.".to_owned(),
                ),
                io::ErrorKind::StorageFull => (
                    "The disk is full",
                    "Free some space, then try again.".to_owned(),
                ),
                // These come from this app and already say what happened.
                io::ErrorKind::InvalidData => ("The file changed", error.to_string()),
                _ => (
                    "The file could not be used",
                    format!("It may be locked by another program or on a disconnected drive. ({error})"),
                ),
            },
            Self::Invalid(text) => ("The request was not sent", text.clone()),
        };
        Explanation {
            headline: headline.to_owned(),
            detail: logging::sanitize(&detail),
        }
    }

    /// Lines for a support report. They never contain credentials.
    pub fn technical(&self) -> String {
        let mut lines = Vec::new();
        if self.status() > 0 {
            lines.push(format!("HTTP status: {}", self.status()));
        }
        if !self.code().is_empty() {
            lines.push(format!("Error code: {}", self.code()));
        }
        if let Self::Service { request_id, .. } = self
            && !request_id.is_empty()
        {
            lines.push(format!("Request ID: {request_id}"));
        }
        lines.push(format!("Message: {}", logging::sanitize(&self.to_string())));
        lines.join("\n")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Explanation {
    pub headline: String,
    pub detail: String,
}

impl fmt::Display for Explanation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}. {}", self.headline, self.detail)
    }
}

fn explain_service(status: u16, code: &str) -> (&'static str, String) {
    let (headline, detail) = match (code, status) {
        ("InvalidAccessKeyId", _) => (
            "The Access Key ID was not recognised",
            "Check it in Settings. It must come from the S3 credentials of an R2 API token.",
        ),
        ("SignatureDoesNotMatch", _) => (
            "The Secret Access Key is incorrect",
            "Enter it again. It is shown only once when the R2 API token is created; if it was lost, create a new token.",
        ),
        ("NoSuchBucket", _) => (
            "The bucket does not exist",
            "No bucket with this name was found in the R2 account. Check the spelling and the Account ID.",
        ),
        ("InvalidBucketName", _) => (
            "The bucket name is not valid",
            "R2 bucket names use lower-case letters, digits and hyphens.",
        ),
        ("NoSuchUpload", _) => (
            "The interrupted upload no longer exists",
            "R2 has discarded it, so it cannot be resumed. Start this file again.",
        ),
        ("EntityTooSmall", _) => (
            "A part was rejected as too small",
            "Every part except the last must be at least 5 MiB. Increase the part size in Settings and upload the file again.",
        ),
        ("InvalidPart" | "InvalidPartOrder", _) => (
            "The upload could not be put together",
            "R2 rejected the list of parts. Upload this file again.",
        ),
        ("KeyTooLongError", _) => (
            "The object key is too long",
            "Object keys are limited to 1024 bytes. Shorten the destination folder or the file name.",
        ),
        ("PreconditionFailed", _) | (_, 412) => (
            "The object changed",
            "It was changed by someone else in the meantime. Refresh the list and try again.",
        ),
        ("SlowDown" | "TooManyRequests" | "Throttling", _) | (_, 408 | 429) => (
            "R2 is limiting the number of requests",
            "Wait a moment and try again. Fewer parallel parts in Settings make this less likely.",
        ),
        (_, 401) => (
            "Authentication failed",
            "R2 rejected the credentials. Check the Access Key ID and Secret Access Key in Settings.",
        ),
        ("AccessDenied", _) | (_, 403) => (
            "Access denied",
            "The token does not permit this on this bucket. It needs the Object Read & Write permission for it.",
        ),
        (_, 404) => (
            "Not found",
            "The bucket or object could not be found. It may have been deleted.",
        ),
        (_, 500..) => (
            "R2 returned a server error",
            "This is usually temporary. Try again in a moment.",
        ),
        _ => {
            let reason = match (status, code) {
                (0, "") => "R2 did not give a reason.".to_owned(),
                (status, "") => format!("HTTP {status}."),
                (status, code) => format!("HTTP {status}, error code {code}."),
            };
            return ("R2 rejected the request", reason);
        }
    };
    (headline, detail.to_owned())
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("cancelled"),
            Self::Service {
                status,
                code,
                message,
                ..
            } => write!(f, "HTTP {status} {code}: {message}"),
            Self::Dns(text)
            | Self::Tls(text)
            | Self::Timeout(text)
            | Self::Network(text)
            | Self::Proxy(text)
            | Self::ProxyLogin(text)
            | Self::Invalid(text) => f.write_str(text),
            Self::File(error) => error.fmt(f),
        }
    }
}

impl StdError for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::File(error)
    }
}

impl<E> From<SdkError<E, HttpResponse>> for Error
where
    E: ProvideErrorMetadata + StdError + 'static,
{
    fn from(error: SdkError<E, HttpResponse>) -> Self {
        match &error {
            SdkError::ServiceError(service) => Self::Service {
                status: service.raw().status().as_u16(),
                code: service.err().code().unwrap_or_default().to_owned(),
                message: service.err().message().unwrap_or_default().to_owned(),
                request_id: error.request_id().unwrap_or_default().to_owned(),
            },
            // An error answer that is not XML, for example from a proxy.
            SdkError::ResponseError(response) if response.raw().status().as_u16() >= 400 => {
                Self::Service {
                    status: response.raw().status().as_u16(),
                    code: String::new(),
                    message: chain(&error),
                    request_id: String::new(),
                }
            }
            SdkError::TimeoutError(_) => Self::Timeout(chain(&error)),
            SdkError::ConstructionFailure(_) => Self::Invalid(chain(&error)),
            _ => from_transport(chain(&error)),
        }
    }
}

/// The HTTP layer gives only text for these.
pub(crate) fn from_transport(text: String) -> Error {
    let lower = text.to_lowercase();
    if lower.contains("proxy authorization required") {
        Error::ProxyLogin(text)
    } else if lower.contains("tunnel error") {
        Error::Proxy(text)
    } else if lower.contains("dns error") || lower.contains("failed to lookup") {
        Error::Dns(text)
    } else if [
        "certificate",
        "fatal alert",
        "peer is incompatible",
        "peer misbehaved",
    ]
    .iter()
    .any(|problem| lower.contains(problem))
    {
        Error::Tls(text)
    } else if lower.contains("timed out") || lower.contains("timeout") {
        Error::Timeout(text)
    } else {
        Error::Network(text)
    }
}

/// The error with everything that caused it.
pub(crate) fn chain(error: &dyn StdError) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(status: u16, code: &str) -> Error {
        Error::Service {
            status,
            code: code.to_owned(),
            message: String::new(),
            request_id: String::new(),
        }
    }

    #[test]
    fn only_temporary_problems_are_retried() {
        for (status, code, expected) in [
            (503, "SlowDown", true),
            (500, "", true),
            (429, "", true),
            (408, "", true),
            (400, "RequestTimeout", true),
            (403, "RequestTimeTooSkewed", true),
            (403, "AccessDenied", false),
            (500, "accessdenied", false),
            (404, "", false),
            (400, "InvalidPart", false),
        ] {
            assert_eq!(
                service(status, code).is_transient(),
                expected,
                "{status} {code}"
            );
        }
        assert!(!Error::Cancelled.is_transient());
        assert!(!Error::File(io::ErrorKind::NotFound.into()).is_transient());
        assert!(Error::File(io::ErrorKind::ResourceBusy.into()).is_transient());
        assert!(
            !from_transport("invalid peer certificate: UnknownIssuer".to_owned()).is_transient()
        );
        assert!(from_transport("dns error: no such host".to_owned()).is_transient());
        let refused = "tunnel error: proxy authorization required";
        assert!(!from_transport(refused.to_owned()).is_transient());
        let unknown = "tunnel error: failed to create underlying connection: dns error";
        let error = from_transport(unknown.to_owned());
        assert!(matches!(error, Error::Proxy(_)), "{error:?}");
        assert!(error.is_transient());
        let refused = "received fatal alert: HandshakeFailure";
        assert!(!from_transport(refused.to_owned()).is_transient());
        for dropped in [
            "client error (Connect): tls handshake eof",
            "Connection reset by peer during handshake",
        ] {
            let error = from_transport(dropped.to_owned());
            assert!(matches!(error, Error::Network(_)), "{error:?}");
            assert!(error.is_transient());
        }
    }

    #[test]
    fn explanations_name_the_cause() {
        for (error, text) in [
            (service(403, "SignatureDoesNotMatch"), "Secret Access Key"),
            (service(403, ""), "Access denied"),
            (service(404, "NoSuchBucket"), "bucket does not exist"),
            (service(418, "Teapot"), "HTTP 418, error code Teapot"),
            (Error::Dns(String::new()), "Account ID"),
        ] {
            let explanation = error.explain().to_string();
            assert!(explanation.contains(text), "{explanation}");
        }
    }

    #[test]
    fn technical_details_hide_secrets() {
        let error = Error::Network("GET https://h/k?X-Amz-Signature=abcdef failed".to_owned());
        assert!(!error.technical().contains("abcdef"));
    }
}
