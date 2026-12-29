//! An update server on this PC and keys to sign with, for tests. Never part of a normal build.
//!
//! Addresses keep their HTTPS form, so that all checks see what they see in a release. Only the last step,
//! the connection, goes to the server here, and only for the host names of running servers.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU16, Ordering},
    },
    thread,
    time::Duration,
};

use aws_lc_rs::{
    encoding::AsDer,
    rand::SystemRandom,
    rsa::{KeyPair, KeySize},
    signature::{KeyPair as _, RSA_PSS_SHA256},
};
use sha2::{Digest, Sha256};
use uploader_core::{
    manifest::{self, Manifest, UpdateSource},
    time,
};
use url::Url;

/// The ports of running servers by host name.
static PORTS: Mutex<Vec<(String, u16)>> = Mutex::new(Vec::new());

/// Proxies by the host name they are used for.
static PROXIES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Where a request for `url` goes, if its host is a test server.
pub(crate) fn target(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    let ports = lock(&PORTS);
    let (_, port) = ports.iter().find(|(name, _)| name == host)?;
    let query = url
        .query()
        .map_or_else(String::new, |query| format!("?{query}"));
    Some(format!("http://127.0.0.1:{port}{}{query}", url.path()))
}

/// Sends requests for `host` through a proxy, whatever Windows says.
pub fn use_proxy(host: &str, address: String) {
    lock(&PROXIES).push((host.to_owned(), address));
}

pub(crate) fn proxy(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    let proxies = lock(&PROXIES);
    let (_, address) = proxies.iter().find(|(name, _)| name == host)?;
    Some(address.clone())
}

/// A key that exists only as long as the test.
pub struct Key(KeyPair);

impl Key {
    #[allow(clippy::new_without_default)]
    pub fn generate() -> Self {
        Self(KeyPair::generate(KeySize::Rsa2048).expect("a new key"))
    }

    /// The form that a release contains.
    pub fn public(&self) -> String {
        let der = self.0.public_key().as_der().expect("a public key");
        manifest::encode_base64(der.as_ref())
    }

    pub fn sign(&self, manifest: &mut Manifest) {
        manifest.signature_algorithm = manifest::ALGORITHM.to_owned();
        let payload = manifest.payload().expect("a valid manifest");
        let mut signature = vec![0; self.0.public_modulus_len()];
        self.0
            .sign(
                &RSA_PSS_SHA256,
                &SystemRandom::new(),
                &payload,
                &mut signature,
            )
            .expect("a signature");
        manifest.signature = manifest::encode_base64(&signature);
    }
}

#[derive(Clone, Default)]
pub struct Reply {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
    has_length: bool,
    bytes_per_second: Option<usize>,
}

impl Reply {
    pub fn ok(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            body,
            has_length: true,
            ..Self::default()
        }
    }

    pub fn status(status: u16) -> Self {
        Self {
            status,
            ..Self::ok(Vec::new())
        }
    }

    pub fn redirect(location: &str) -> Self {
        Self {
            location: Some(location.to_owned()),
            ..Self::status(302)
        }
    }

    pub fn without_length(mut self) -> Self {
        self.has_length = false;
        self
    }

    pub fn slowly(mut self, bytes_per_second: usize) -> Self {
        self.bytes_per_second = Some(bytes_per_second);
        self
    }
}

#[derive(Default)]
struct Shared {
    replies: Mutex<HashMap<String, Reply>>,
    requests: Mutex<Vec<String>>,
}

/// Runs until the program ends.
pub struct Server {
    host: String,
    port: u16,
    shared: Arc<Shared>,
}

impl Server {
    #[allow(clippy::new_without_default)]
    pub fn start() -> Self {
        static NUMBER: AtomicU16 = AtomicU16::new(1);
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = listener.local_addr().expect("an address").port();
        let host = format!(
            "updates{}.example.test",
            NUMBER.fetch_add(1, Ordering::Relaxed)
        );
        lock(&PORTS).push((host.clone(), port));
        let shared = Arc::new(Shared::default());
        let server = shared.clone();
        thread::spawn(move || {
            for connection in listener.incoming().flatten() {
                let shared = server.clone();
                thread::spawn(move || shared.answer(connection));
            }
        });
        Self { host, port, shared }
    }

    pub fn source(&self, key: &Key) -> UpdateSource {
        UpdateSource {
            manifest_url: format!("https://{}/channel/manifest.json", self.host),
            manifest_public_key: key.public(),
        }
    }

    /// Describes an installer at "/releases/Setup.exe". It still has to be signed.
    pub fn manifest(&self, version: &str, installer: &[u8]) -> Manifest {
        Manifest {
            schema_version: 1,
            version: version.to_owned(),
            installer_url: format!("https://{}/releases/Setup.exe", self.host),
            sha256: Sha256::digest(installer)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
            size_bytes: installer.len() as i64,
            published_utc: time::now(),
            notes: "Synthetic release notes".to_owned(),
            signature_algorithm: String::new(),
            signature: String::new(),
        }
    }

    pub fn publish(&self, manifest: &Manifest, installer: &[u8]) {
        let json = serde_json::to_vec(manifest).expect("JSON");
        self.set("/channel/manifest.json", Reply::ok(json));
        self.set("/releases/Setup.exe", Reply::ok(installer.to_vec()));
    }

    pub fn set(&self, path: &str, reply: Reply) {
        lock(&self.shared.replies).insert(path.to_owned(), reply);
    }

    /// Request lines and headers.
    pub fn requests(&self) -> Vec<String> {
        lock(&self.shared.requests).clone()
    }

    /// The real address of this server, without HTTPS.
    pub fn plain_address(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

impl Shared {
    /// Answers one request and closes the connection. Errors mean that the client has gone.
    fn answer(&self, mut connection: TcpStream) {
        let mut request = String::new();
        let mut reader = BufReader::new(&connection);
        while !request.ends_with("\r\n\r\n") {
            if !matches!(reader.read_line(&mut request), Ok(1..)) {
                return;
            }
        }
        let address = request.split(' ').nth(1).unwrap_or_default();
        let path = address.split('?').next().unwrap_or_default().to_owned();
        lock(&self.requests).push(request);
        let reply = lock(&self.replies).get(&path).cloned();
        let reply = reply.unwrap_or_else(|| Reply::status(404));

        let mut head = format!("HTTP/1.1 {} Test\r\nConnection: close\r\n", reply.status);
        if reply.has_length {
            head += &format!("Content-Length: {}\r\n", reply.body.len());
        }
        if let Some(location) = &reply.location {
            head += &format!("Location: {location}\r\n");
        }
        head += "\r\n";
        if connection.write_all(head.as_bytes()).is_err() {
            return;
        }
        let piece = reply
            .bytes_per_second
            .map_or(1 << 16, |speed| (speed / 20).max(1));
        for piece in reply.body.chunks(piece) {
            if connection.write_all(piece).is_err() {
                return;
            }
            if reply.bytes_per_second.is_some() {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}
