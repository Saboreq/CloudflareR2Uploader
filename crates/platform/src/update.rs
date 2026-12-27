//! Finds, downloads and checks new versions. Nothing here starts an installer by itself.
//!
//! The order of the checks is fixed: the signature of the manifest, then its version, then the size and
//! SHA-256 of the installer, which stays locked from its last check until it runs.

use std::{
    fmt,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use aws_smithy_http_client::{
    Connector,
    proxy::ProxyConfig,
    tls::{Provider, rustls_provider::CryptoMode},
};
use aws_smithy_runtime_api::{
    client::{http::HttpConnector, orchestrator::HttpRequest},
    http::Headers,
};
use aws_smithy_types::byte_stream::ByteStream;
use sha2::{Digest, Sha256};
use uploader_core::{
    manifest::{self, Manifest, UpdateSource},
    version::SemanticVersion,
};
use url::Url;

use crate::{installer, signature};

/// Written next to the program when the installer is built, as in 1.x.
const SOURCE_FILE: &str = "update-source.json";
const MAX_JSON: u64 = 64 * 1024;
const MAX_REDIRECTS: usize = 5;
/// The longest wait for an answer, and for the next piece of a file.
const TIMEOUT: Duration = Duration::from_secs(30);
const KEEP_DOWNLOADS: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Debug)]
pub enum Error {
    /// The server could not be reached or did not send the file.
    Network(String),
    /// The proxy wants a name and password.
    ProxyLogin,
    /// What the server sent, or what is on the disk, is not what the publisher signed.
    Rejected(&'static str),
    File(io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(text) => f.write_str(text),
            Self::ProxyLogin => f.write_str("The proxy asks for a password."),
            Self::Rejected(text) => f.write_str(text),
            Self::File(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::File(error)
    }
}

/// Where updates come from, and whose signature they need.
#[derive(Clone, Debug)]
pub struct Channel {
    manifest: Url,
    public_key: String,
}

impl Channel {
    /// The channel of this installation. Nothing means that this copy never updates itself.
    pub fn installed() -> Option<Self> {
        Self::read(std::env::current_exe().ok()?.parent()?)
    }

    fn read(folder: &Path) -> Option<Self> {
        let file = File::open(folder.join(SOURCE_FILE)).ok()?;
        let mut json = Vec::new();
        file.take(MAX_JSON + 1).read_to_end(&mut json).ok()?;
        if json.len() as u64 > MAX_JSON {
            return None;
        }
        Self::new(serde_json::from_slice(&json).ok()?)
    }

    pub fn new(source: UpdateSource) -> Option<Self> {
        let is_valid = manifest::is_https_url(&source.manifest_url)
            && signature::is_valid_public_key(&source.manifest_public_key);
        Some(Self {
            manifest: Url::parse(&source.manifest_url).ok().filter(|_| is_valid)?,
            public_key: source.manifest_public_key,
        })
    }

    /// Returns the published version if it is newer than `current`.
    pub async fn check(&self, current: &str) -> Result<Option<Manifest>> {
        let installed = SemanticVersion::parse(current)
            .ok_or(Error::Rejected("The installed version is not valid."))?;
        let mut url = self.manifest.clone();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        // Asks caches for the current file.
        url.query_pairs_mut()
            .append_pair("check", &now.as_secs().to_string());
        let mut body = Body::get(url, current).await?;
        let mut json = Vec::new();
        while let Some(piece) = body.next(MAX_JSON).await? {
            json.extend_from_slice(piece.as_ref());
        }
        let manifest = Manifest::parse(&json)
            .map_err(|_| Error::Rejected("The update manifest is not valid JSON."))?;
        self.verify(&manifest)?;
        let available = SemanticVersion::parse(&manifest.version)
            .ok_or(Error::Rejected("The update manifest version is invalid."))?;
        Ok((available > installed).then_some(manifest))
    }

    /// Every step checks the signature again, so that it never depends on where a manifest came from.
    fn verify(&self, manifest: &Manifest) -> Result<()> {
        if signature::verify(manifest, &self.public_key) {
            Ok(())
        } else {
            Err(Error::Rejected("The update manifest signature is invalid."))
        }
    }

    /// Downloads the installer to `folder` and returns its path. `on_progress` gets the number of bytes.
    pub async fn download(
        &self,
        manifest: &Manifest,
        current: &str,
        folder: &Path,
        on_progress: impl Fn(u64),
    ) -> Result<PathBuf> {
        self.verify(manifest)?;
        let url = Url::parse(&manifest.installer_url)
            .map_err(|_| Error::Rejected("The installer address is invalid."))?;
        fs::create_dir_all(folder)?;
        remove_old_downloads(folder);
        // The version was checked, so it has no characters that mean something in a path.
        let path = folder.join(format!(
            "CloudflareR2Uploader-v{}-Setup.exe",
            manifest.version
        ));
        let partial = Partial::new(&path)?;

        let size = manifest.size_bytes as u64;
        let wrong_size =
            || Error::Rejected("The installer length does not match the update manifest.");
        let mut body = Body::get(url, current).await?;
        if body.length.is_some_and(|length| length != size) {
            return Err(wrong_size());
        }
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .open(&partial.0)?;
        let mut hash = Sha256::new();
        while let Some(piece) = body.next(size).await? {
            file.write_all(piece.as_ref())?;
            hash.update(piece.as_ref());
            on_progress(body.received);
        }
        drop(file);
        if body.received != size {
            return Err(wrong_size());
        }
        if hex(&hash.finalize()) != manifest.sha256 {
            return Err(Error::Rejected(
                "The downloaded installer failed SHA-256 verification.",
            ));
        }
        remove(&path)?;
        fs::rename(&partial.0, &path)?;
        Ok(path)
    }

    /// Locks the installer and checks it once more. It stays locked as long as the result exists.
    pub fn open_verified(&self, manifest: &Manifest, path: &Path) -> Result<VerifiedInstaller> {
        self.verify(manifest)?;
        let mut file = installer::open_locked(path)?;
        if file.metadata()?.len() != manifest.size_bytes as u64 {
            return Err(Error::Rejected(
                "The installer length no longer matches the update manifest.",
            ));
        }
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 1 << 16];
        loop {
            match file.read(&mut buffer)? {
                0 => break,
                length => hash.update(&buffer[..length]),
            }
        }
        if hex(&hash.finalize()) != manifest.sha256 {
            return Err(Error::Rejected(
                "The installer no longer matches the signed update manifest.",
            ));
        }
        Ok(VerifiedInstaller {
            path: path.to_owned(),
            _lock: file,
        })
    }
}

/// An installer that nobody can change any more.
#[derive(Debug)]
pub struct VerifiedInstaller {
    path: PathBuf,
    _lock: File,
}

impl VerifiedInstaller {
    pub fn start(&self) -> io::Result<()> {
        installer::start(&self.path)
    }
}

/// A download that is removed unless it was renamed.
struct Partial(PathBuf);

impl Partial {
    fn new(path: &Path) -> io::Result<Self> {
        let mut name = path.as_os_str().to_owned();
        name.push(".download");
        let partial = Self(name.into());
        remove(&partial.0)?;
        Ok(partial)
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        let _ = remove(&self.0);
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Removes installers that were downloaded more than a week ago.
pub fn remove_old_downloads(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let is_download = name.starts_with("CloudflareR2Uploader-") && name.contains("-Setup.exe");
        let modified = entry.metadata().and_then(|data| data.modified());
        let is_old =
            modified.is_ok_and(|time| time.elapsed().is_ok_and(|age| age > KEEP_DOWNLOADS));
        if is_download && is_old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The contents of a web address, piece by piece.
struct Body {
    stream: ByteStream,
    /// What the server says about the whole length.
    length: Option<u64>,
    received: u64,
}

impl Body {
    /// Follows redirects, but never to an address without HTTPS.
    async fn get(mut url: Url, version: &str) -> Result<Self> {
        for _ in 0..=MAX_REDIRECTS {
            if !manifest::is_https_url(url.as_str()) {
                return Err(Error::Rejected("An update address does not use HTTPS."));
            }
            let connector = connector(&url).await?;
            let mut request = HttpRequest::empty();
            request
                .set_uri(target(&url))
                .map_err(|error| Error::Network(error.to_string()))?;
            request
                .headers_mut()
                .insert("user-agent", format!("CloudflareR2Uploader/{version}"));
            let response = in_time(connector.call(request))
                .await?
                .map_err(|error| network(chain(&error)))?;
            match response.status().as_u16() {
                200 => {
                    return Ok(Self {
                        length: length(response.headers()),
                        stream: ByteStream::new(response.into_body()),
                        received: 0,
                    });
                }
                301 | 302 | 303 | 307 | 308 => {
                    let location = response.headers().get("location");
                    url = location
                        .and_then(|location| url.join(location).ok())
                        .ok_or(Error::Rejected("An update address leads nowhere."))?;
                    // An address may name a place in a page, which means nothing here.
                    url.set_fragment(None);
                }
                status => {
                    return Err(Error::Network(format!(
                        "The server answered HTTP {status}."
                    )));
                }
            }
        }
        Err(Error::Rejected("An update address leads in circles."))
    }

    /// The next piece, or nothing at the end. More than `most` bytes in total are an error.
    async fn next(&mut self, most: u64) -> Result<Option<impl AsRef<[u8]> + use<>>> {
        if self.length.is_some_and(|length| length > most) {
            return Err(Error::Rejected(
                "The downloaded file is larger than allowed.",
            ));
        }
        let Some(piece) = in_time(self.stream.next()).await? else {
            return Ok(None);
        };
        let piece = piece.map_err(|error| Error::Network(chain(&error)))?;
        self.received += piece.len() as u64;
        if self.received > most {
            return Err(Error::Rejected(
                "The downloaded file is larger than allowed.",
            ));
        }
        Ok(Some(piece))
    }
}

/// The way to one address. Each redirect may need another proxy.
async fn connector(url: &Url) -> Result<Connector> {
    let url = url.clone();
    let proxy = tokio::task::spawn_blocking(move || proxy_for(&url))
        .await
        .map_err(|error| Error::Network(error.to_string()))?;
    let config = match proxy {
        Some(address) => {
            ProxyConfig::https(address).map_err(|error| Error::Network(error.to_string()))?
        }
        None => ProxyConfig::disabled(),
    };
    Ok(Connector::builder()
        .proxy_config(config)
        .tls_provider(Provider::Rustls(CryptoMode::AwsLc))
        .build())
}

fn proxy_for(url: &Url) -> Option<String> {
    #[cfg(any(test, feature = "test-build"))]
    if let Some(proxy) = crate::test_updates::proxy(url) {
        return Some(proxy);
    }
    crate::proxy::for_url(url)
}

/// The HTTP layer gives only text for this.
fn network(text: String) -> Error {
    if text.contains("proxy authorization required") {
        Error::ProxyLogin
    } else {
        Error::Network(text)
    }
}

fn length(headers: &Headers) -> Option<u64> {
    headers.get("content-length")?.parse().ok()
}

/// Test programs send some addresses to a server on this PC. Everything else is as it seems.
fn target(url: &Url) -> String {
    #[cfg(any(test, feature = "test-build"))]
    if let Some(local) = crate::test_updates::target(url) {
        return local;
    }
    url.to_string()
}

async fn in_time<T>(future: impl Future<Output = T>) -> Result<T> {
    tokio::time::timeout(TIMEOUT, future)
        .await
        .map_err(|_| Error::Network("The server did not answer in time.".to_owned()))
}

/// The error with everything that caused it.
fn chain(error: &dyn std::error::Error) -> String {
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
    use std::{net::TcpListener, sync::Mutex, thread::JoinHandle};

    use super::*;
    use crate::test_updates::{Key, Reply, Server};

    /// A server with one signed release.
    struct Release {
        server: Server,
        channel: Channel,
        manifest: Manifest,
        folder: tempfile::TempDir,
    }

    const SETUP: &[u8] = b"synthetic setup executable";

    impl Release {
        fn new(version: &str) -> Self {
            let server = Server::start();
            let key = Key::generate();
            let mut manifest = server.manifest(version, SETUP);
            key.sign(&mut manifest);
            let channel = Channel::new(server.source(&key)).unwrap();
            server.publish(&manifest, SETUP);
            Self {
                server,
                channel,
                manifest,
                folder: tempfile::tempdir().unwrap(),
            }
        }

        async fn check(&self) -> Result<Option<Manifest>> {
            self.channel.check("1.0.0").await
        }

        async fn download(&self) -> Result<PathBuf> {
            let folder = self.folder.path().join("Updates");
            self.channel
                .download(&self.manifest, "1.0.0", &folder, |_| {})
                .await
        }

        fn files(&self) -> usize {
            fs::read_dir(self.folder.path().join("Updates")).map_or(0, |files| files.count())
        }
    }

    fn rejected<T: fmt::Debug>(result: Result<T>, part: &str) {
        match result {
            Err(Error::Rejected(text)) => assert!(text.contains(part), "{text}"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_newer_signed_version_is_offered() {
        let release = Release::new("1.1.0");
        let found = release.check().await.unwrap().unwrap();
        assert_eq!(found, release.manifest);
        let requests = release.server.requests();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with("GET /channel/manifest.json?check="));
        assert!(requests[0].contains("CloudflareR2Uploader/1.0.0"));
    }

    #[tokio::test]
    async fn the_same_and_older_versions_are_not_offered() {
        for version in ["1.0.0", "0.9.9", "1.0.0-rc.1"] {
            assert_eq!(
                Release::new(version).check().await.unwrap(),
                None,
                "{version}"
            );
        }
    }

    #[tokio::test]
    async fn the_signature_is_checked_before_the_version() {
        // An older version would be fine, if the signature did not come first.
        for version in ["0.1.0", "9.0.0"] {
            let mut release = Release::new(version);
            release.manifest.notes.push_str(" altered");
            release.server.publish(&release.manifest, SETUP);
            rejected(release.check().await, "signature");
            Key::generate().sign(&mut release.manifest);
            release.server.publish(&release.manifest, SETUP);
            rejected(release.check().await, "signature");
            release.manifest.signature.clear();
            release.server.publish(&release.manifest, SETUP);
            rejected(release.check().await, "signature");
        }
    }

    #[tokio::test]
    async fn manifests_that_are_not_plain_json_are_rejected() {
        let release = Release::new("1.1.0");
        let mut json = serde_json::to_vec(&release.manifest).unwrap();
        json.extend_from_slice(b"{}");
        let path = "/channel/manifest.json";
        release.server.set(path, Reply::ok(json));
        rejected(release.check().await, "JSON");
        release.server.set(path, Reply::ok(vec![b' '; 65 * 1024]));
        rejected(release.check().await, "larger");
        // The same without telling the length first.
        let reply = Reply::ok(vec![b' '; 65 * 1024]).without_length();
        release.server.set(path, reply);
        rejected(release.check().await, "larger");
        release.server.set(path, Reply::status(404));
        assert!(matches!(release.check().await, Err(Error::Network(_))));
    }

    #[tokio::test]
    async fn redirects_never_leave_https() {
        let release = Release::new("1.1.0");
        let json = serde_json::to_vec(&release.manifest).unwrap();
        release.server.set("/moved.json", Reply::ok(json));
        let path = "/channel/manifest.json";
        release.server.set(path, Reply::redirect("/moved.json"));
        assert!(release.check().await.unwrap().is_some());
        let before = release.server.requests().len();
        // This server would even answer.
        let plain = release.server.plain_address("/moved.json");
        release.server.set(path, Reply::redirect(&plain));
        rejected(release.check().await, "HTTPS");
        assert_eq!(release.server.requests().len(), before + 1);
        release.server.set(path, Reply::redirect(path));
        rejected(release.check().await, "circles");
    }

    /// Answers one CONNECT request, and returns it with what the client sends next.
    fn proxy(answer: &'static str) -> (String, JoinHandle<(String, Vec<u8>)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                connection.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let answer = format!("HTTP/1.1 {answer} Test\r\n\r\n");
            connection.write_all(answer.as_bytes()).unwrap();
            let mut next = vec![0; 4096];
            let length = connection.read(&mut next).unwrap_or(0);
            next.truncate(length);
            (String::from_utf8(request).unwrap(), next)
        });
        (address, seen)
    }

    /// The host names exist nowhere, so only the proxy can have been asked for them.
    #[tokio::test]
    async fn updates_go_through_the_proxy() {
        let get = async |host: &str, proxy: String| {
            crate::test_updates::use_proxy(host, proxy);
            let url = Url::parse(&format!("https://{host}/manifest.json")).unwrap();
            Body::get(url, "1.0.0").await.map(|body| body.received)
        };
        let (address, seen) = proxy("200");
        let result = get("open.example.test", address).await;
        assert!(matches!(result, Err(Error::Network(_))), "{result:?}");
        let (request, next) = seen.join().unwrap();
        assert!(request.starts_with("CONNECT open.example.test:443 HTTP/1.1\r\n"));
        // A TLS handshake for the server behind the proxy.
        assert_eq!(next[0], 0x16);
        let name = b"open.example.test";
        assert!(next.windows(name.len()).any(|part| part == name));

        let (address, seen) = proxy("407");
        let result = get("closed.example.test", address).await;
        assert!(matches!(result, Err(Error::ProxyLogin)), "{result:?}");
        let (_, next) = seen.join().unwrap();
        assert!(next.is_empty());
    }

    #[tokio::test]
    async fn an_installer_is_downloaded_and_checked() {
        let release = Release::new("2.0.0");
        let progress = Mutex::new(Vec::new());
        let folder = release.folder.path().join("Updates");
        let path = release
            .channel
            .download(&release.manifest, "1.0.0", &folder, |bytes| {
                progress.lock().unwrap().push(bytes);
            })
            .await
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), SETUP);
        assert_eq!(progress.lock().unwrap().last(), Some(&(SETUP.len() as u64)));
        assert_eq!(release.files(), 1);
        // A second download replaces the first.
        fs::write(&path, "something else").unwrap();
        assert_eq!(release.download().await.unwrap(), path);
        assert_eq!(fs::read(&path).unwrap(), SETUP);
    }

    #[tokio::test]
    async fn a_wrong_installer_leaves_nothing_behind() {
        let release = Release::new("2.0.1");
        let path = "/releases/Setup.exe";
        let mut same_length = SETUP.to_vec();
        same_length[0] ^= 1;
        let longer = [SETUP, b"!"].concat();
        for (reply, expected) in [
            (Reply::ok(same_length), "SHA-256"),
            (Reply::ok(longer.clone()), "length"),
            (Reply::ok(longer).without_length(), "larger"),
            (Reply::ok(b"short".to_vec()).without_length(), "length"),
        ] {
            release.server.set(path, reply);
            rejected(release.download().await, expected);
            assert_eq!(release.files(), 0);
        }
    }

    #[tokio::test]
    async fn nothing_is_requested_for_a_manifest_with_a_wrong_signature() {
        let mut release = Release::new("2.0.0");
        let other = release.server.source(&Key::generate());
        let trusted = std::mem::replace(&mut release.channel, Channel::new(other).unwrap());
        rejected(release.download().await, "signature");
        release.channel = trusted;
        release.manifest.installer_url = "https://attacker.example/Setup.exe".to_owned();
        rejected(release.download().await, "signature");
        assert!(release.server.requests().is_empty());
        assert!(!release.folder.path().join("Updates").exists());
    }

    #[tokio::test]
    async fn the_installer_is_checked_again_before_it_starts() {
        let release = Release::new("2.0.0");
        let path = release.download().await.unwrap();
        let manifest = &release.manifest;
        drop(release.channel.open_verified(manifest, &path).unwrap());

        let mut replaced = SETUP.to_vec();
        replaced[3] ^= 1;
        fs::write(&path, &replaced).unwrap();
        rejected(release.channel.open_verified(manifest, &path), "no longer");
        fs::write(&path, "short").unwrap();
        rejected(release.channel.open_verified(manifest, &path), "length");
        fs::write(&path, SETUP).unwrap();
        let other = Channel::new(release.server.source(&Key::generate())).unwrap();
        rejected(other.open_verified(manifest, &path), "signature");
        fs::remove_file(&path).unwrap();
        let missing = release.channel.open_verified(manifest, &path);
        assert!(matches!(missing, Err(Error::File(_))));
    }

    #[test]
    fn only_a_complete_channel_is_used() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(SOURCE_FILE);
        let source = UpdateSource {
            manifest_url: "https://updates.example.test/channel/manifest.json".to_owned(),
            manifest_public_key: Key::generate().public(),
        };
        assert!(Channel::read(folder.path()).is_none());
        let good = serde_json::to_string(&source).unwrap();
        // The release script ends the file with an empty line.
        fs::write(&file, format!("{good}\r\n")).unwrap();
        assert!(Channel::read(folder.path()).is_some());
        for bad in [
            good.replace("https:", "http:"),
            good.replace(&source.manifest_public_key, "not-base64"),
            good.replace(",\"manifestPublicKey\"", ",\"other\""),
            format!("{good}{{}}"),
            format!("{good}{}", " ".repeat(64 * 1024)),
        ] {
            assert_ne!(bad, good);
            fs::write(&file, bad).unwrap();
            assert!(Channel::read(folder.path()).is_none());
        }
    }

    #[test]
    fn only_old_downloads_are_removed() {
        let folder = tempfile::tempdir().unwrap();
        let old = SystemTime::now() - KEEP_DOWNLOADS - Duration::from_secs(60);
        for (name, time) in [
            ("CloudflareR2Uploader-v1.0.0-Setup.exe", old),
            ("CloudflareR2Uploader-v1.1.0-Setup.exe.download", old),
            ("CloudflareR2Uploader-v1.2.0-Setup.exe", SystemTime::now()),
            ("other.exe", old),
        ] {
            let file = File::create(folder.path().join(name)).unwrap();
            file.set_modified(time).unwrap();
        }
        remove_old_downloads(folder.path());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }
}
