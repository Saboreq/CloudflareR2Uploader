use std::sync::Mutex;

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use uploader_core::settings::BucketProfile;
use url::Url;

use super::*;
use crate::error::Error;

/// This name exists nowhere, so only a proxy can have been asked for it.
const HOST: &str = "bucket.example.test";

/// A request, and what the client sent after the answer.
type Seen = (String, Vec<u8>);

/// Answers every CONNECT request the same way.
struct Proxy {
    address: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Proxy {
    async fn start(answer: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let seen = Arc::<Mutex<Vec<Seen>>>::default();
        let sink = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut connection, _)) = listener.accept().await {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(connection.read_u8().await.unwrap());
                }
                let answer = format!("HTTP/1.1 {answer} Test\r\n\r\n");
                connection.write_all(answer.as_bytes()).await.unwrap();
                let mut next = vec![0; 4096];
                let length = connection.read(&mut next).await.unwrap_or(0);
                next.truncate(length);
                let request = String::from_utf8(request).unwrap();
                sink.lock().unwrap().push((request, next));
            }
        });
        Self { address, seen }
    }

    /// What was seen since the last time. The last request may still be on its way into the list.
    async fn take(&self) -> Vec<Seen> {
        for _ in 0..200 {
            if !self.seen.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        std::mem::take(&mut self.seen.lock().unwrap())
    }
}

impl Fixture {
    fn connect_through(
        &self,
        endpoint: &str,
        find: impl Fn(&Url) -> Option<String> + Send + Sync + 'static,
    ) -> Connection {
        let profile = BucketProfile {
            bucket_name: BUCKET.to_owned(),
            custom_endpoint: endpoint.to_owned(),
            ..BucketProfile::default()
        };
        let credentials = Credentials::new(ACCESS_KEY, SECRET_KEY);
        let log = self.log.clone();
        Connection::new(&profile, &credentials, &self.settings, log, find).unwrap()
    }

    fn log_text(&self) -> String {
        let logs = std::fs::read_dir(self.path("Logs")).unwrap();
        logs.map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
            .collect()
    }
}

#[tokio::test]
async fn requests_go_through_the_proxy_of_the_moment() {
    let fixture = Fixture::new().await;
    let (first, second) = (Proxy::start("200").await, Proxy::start("200").await);
    let current = Arc::new(Mutex::new(Some(format!("http://{}", first.address))));
    let find = {
        let current = current.clone();
        move |url: &Url| {
            assert_eq!(url.host_str(), Some(HOST));
            current.lock().unwrap().clone()
        }
    };
    let connection = fixture.connect_through(&format!("https://{HOST}"), find);

    assert!(connection.test(&never()).await.is_err());
    let seen = first.take().await;
    let (request, next) = &seen[0];
    assert!(
        request.starts_with(&format!("CONNECT {HOST}:443 HTTP/1.1\r\n")),
        "{request}"
    );
    // A TLS handshake for the server behind the proxy, so the proxy sees nothing else.
    assert_eq!(next[0], 0x16);
    assert!(next.windows(HOST.len()).any(|p| p == HOST.as_bytes()));

    // The same connection follows a change of the settings.
    *current.lock().unwrap() = Some(format!("http://{}", second.address));
    assert!(connection.test(&never()).await.is_err());
    assert!(!second.take().await.is_empty());
    *current.lock().unwrap() = None;
    let error = connection.test(&never()).await.unwrap_err();
    assert!(!matches!(error, Error::Proxy(_)), "{error:?}");
    assert!(first.seen.lock().unwrap().is_empty());
    assert!(second.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_password_for_the_proxy_is_sent_but_never_logged() {
    let fixture = Fixture::new().await;
    let proxy = Proxy::start("407").await;
    let address = format!("http://name:pass-word@{}", proxy.address);
    let connection =
        fixture.connect_through(&format!("https://{HOST}"), move |_| Some(address.clone()));
    let error = connection.test(&never()).await.unwrap_err();
    assert!(matches!(error, Error::ProxyLogin(_)), "{error:?}");
    assert!(error.explain().headline.contains("password"));
    let seen = proxy.take().await;
    let request = seen[0].0.to_lowercase();
    let sent = "bmFtZTpwYXNzLXdvcmQ=";
    assert!(request.contains(&format!(
        "proxy-authorization: basic {}",
        sent.to_lowercase()
    )));
    for text in [
        error.technical(),
        format!("{error:?}"),
        format!("{:?}", connection.client),
        fixture.log_text(),
    ] {
        assert!(
            !text.contains("pass-word") && !text.contains(sent),
            "{text}"
        );
    }
}

#[tokio::test]
async fn a_proxy_that_refuses_or_is_gone_is_named() {
    let fixture = Fixture::new().await;
    let refusing = Proxy::start("403").await.address;
    let gone = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().to_string()
    };
    for address in [refusing, gone] {
        let find = move |_: &Url| Some(format!("http://{address}"));
        let connection = fixture.connect_through(&format!("https://{HOST}"), find);
        let error = connection.test(&never()).await.unwrap_err();
        assert!(matches!(error, Error::Proxy(_)), "{error:?}");
    }
}

/// Whatever the search for a proxy says.
#[tokio::test]
async fn the_test_server_is_never_reached_through_a_proxy() {
    let fixture = Fixture::new().await;
    let proxy = Proxy::start("200").await;
    let address = format!("http://{}", proxy.address);
    let endpoint = fixture.server.endpoint();
    let connection = fixture.connect_through(&endpoint, move |_| Some(address.clone()));
    connection.test(&never()).await.unwrap();
    assert!(proxy.seen.lock().unwrap().is_empty());
}
