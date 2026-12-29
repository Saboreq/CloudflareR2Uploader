//! Checks AWS signature version 4, so that wrong keys fail here as they do on R2.

use hmac::{Hmac, KeyInit, Mac};
use hyper::http::request::Parts;
use sha2::{Digest, Sha256};

use crate::query;

/// The error code R2 would answer with.
pub fn check(request: &Parts, access_key: &str, secret_key: &str) -> Result<(), &'static str> {
    let header = |name: &str| {
        let value = request.headers.get(name)?;
        value.to_str().ok()
    };
    let raw_query = request.uri.query().unwrap_or_default();
    let (credential, signed_headers, signature, date) = match header("authorization") {
        Some(authorization) => {
            let field = |name: &str| {
                let start = authorization.find(name)? + name.len();
                authorization[start..].split([',', ' ']).next()
            };
            (
                field("Credential=").map(str::to_owned),
                field("SignedHeaders=").map(str::to_owned),
                field("Signature=").map(str::to_owned),
                header("x-amz-date").map(str::to_owned),
            )
        }
        None => (
            query::get(raw_query, "X-Amz-Credential"),
            query::get(raw_query, "X-Amz-SignedHeaders"),
            query::get(raw_query, "X-Amz-Signature"),
            query::get(raw_query, "X-Amz-Date"),
        ),
    };
    let (Some(credential), Some(signed_headers), Some(signature), Some(date)) =
        (credential, signed_headers, signature, date)
    else {
        return Err("AccessDenied");
    };
    let (key, scope) = credential.split_once('/').ok_or("AccessDenied")?;
    if key != access_key {
        return Err("InvalidAccessKeyId");
    }

    let mut pairs: Vec<&str> = raw_query
        .split('&')
        .filter(|pair| !pair.is_empty() && !pair.starts_with("X-Amz-Signature="))
        .collect();
    pairs.sort_unstable();
    let canonical_query: Vec<String> = pairs
        .iter()
        .map(|pair| {
            if pair.contains('=') {
                (*pair).to_owned()
            } else {
                format!("{pair}=")
            }
        })
        .collect();
    let mut canonical = format!(
        "{}\n{}\n{}\n",
        request.method,
        request.uri.path(),
        canonical_query.join("&")
    );
    for name in signed_headers.split(';') {
        let value = header(name).unwrap_or_default();
        let value: Vec<&str> = value.split_whitespace().collect();
        canonical.push_str(&format!("{name}:{}\n", value.join(" ")));
    }
    let payload = header("x-amz-content-sha256").unwrap_or("UNSIGNED-PAYLOAD");
    canonical.push_str(&format!("\n{signed_headers}\n{payload}"));

    let text = format!(
        "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let key = scope
        .split('/')
        .fold(format!("AWS4{secret_key}").into_bytes(), |key, part| {
            sign(&key, part)
        });
    if hex(&sign(&key, &text)) == signature {
        Ok(())
    } else {
        Err("SignatureDoesNotMatch")
    }
}

fn sign(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any key length is allowed");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
