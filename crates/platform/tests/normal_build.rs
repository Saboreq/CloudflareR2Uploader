//! Unit tests may use a server on this PC. These tests see the crate as a release does, which may not.
#![cfg(not(feature = "test-build"))]

use std::{net::TcpListener, time::Duration};

use uploader_core::manifest::UpdateSource;
use uploader_platform::update::{Channel, Error};

/// A valid key that belongs to nobody any more.
const KEY: &str = include_str!("../../core/tests/fixtures/manifest-public-key.txt");

fn channel(url: &str) -> Option<Channel> {
    Channel::new(UpdateSource {
        manifest_url: url.to_owned(),
        manifest_public_key: KEY.to_owned(),
    })
}

#[test]
fn an_address_without_https_is_refused() {
    assert!(channel("https://127.0.0.1/manifest.json").is_some());
    for url in [
        "http://127.0.0.1/manifest.json",
        "http://127.0.0.1:8080/manifest.json",
        "http://localhost/manifest.json",
        "http://updates.example.com/manifest.json",
        "file:///C:/manifest.json",
        "//127.0.0.1/manifest.json",
    ] {
        assert!(channel(url).is_none(), "{url}");
    }
}

/// Test programs reach their server without TLS. A normal build always starts with a handshake.
#[tokio::test]
async fn nothing_is_sent_without_encryption() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let first_byte = std::thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        let mut byte = [0];
        std::io::Read::read_exact(&mut connection, &mut byte).unwrap();
        byte[0]
    });
    let channel = channel(&format!("https://127.0.0.1:{port}/manifest.json")).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(20), channel.check("1.0.0")).await;
    assert!(matches!(result, Ok(Err(Error::Network(_)))), "{result:?}");
    // A TLS handshake record, not the "G" of "GET".
    assert_eq!(first_byte.join().unwrap(), 0x16);
}
