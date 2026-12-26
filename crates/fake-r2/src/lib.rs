//! A local stand-in for Cloudflare R2, for tests only.
//!
//! It checks signatures, keeps everything in memory, and can cause the problems a real network has.
//! `PUT /-/faults` with a JSON body changes the problems while it runs; `GET /-/faults` shows them.

pub mod faults;
mod query;
pub mod samples;
mod signature;
pub mod store;

use std::{
    collections::BTreeMap,
    convert::Infallible,
    fmt::Write,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use bytes::{Bytes, BytesMut};
use chrono::SecondsFormat;
use http_body_util::{BodyExt, Channel, Either, Full};
use hyper::{
    Method, Request, Response, StatusCode, body::Incoming, header, http::request::Parts,
    server::conn::http1, service::service_fn,
};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use faults::{Fault, Faults, Rule};
use store::{Object, Store};

pub const ACCESS_KEY: &str = "fake-access-key";
pub const SECRET_KEY: &str = "fake-secret-key";
pub const BUCKET: &str = "test-bucket";

type Body = Either<Full<Bytes>, Channel<Bytes, Infallible>>;

/// What a request should do, or why the connection closes.
struct Dropped;

#[derive(Default)]
struct Shared {
    store: Mutex<Store>,
    faults: Mutex<Faults>,
    log: Mutex<Vec<String>>,
}

/// A running server. It stops when this is dropped.
pub struct FakeR2 {
    address: SocketAddr,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeR2 {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl FakeR2 {
    /// Listens on this PC only. Port 0 picks a free one.
    pub async fn start(port: u16) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port)).await?;
        let address = listener.local_addr()?;
        let shared = Arc::<Shared>::default();
        let state = shared.clone();
        let task = tokio::spawn(async move {
            // Connections end together with this task.
            let mut connections = tokio::task::JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                let state = state.clone();
                connections.spawn(async move {
                    let service = service_fn(move |request| serve(state.clone(), request));
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
                while connections.try_join_next().is_some() {}
            }
        });
        Ok(Self {
            address,
            shared,
            task,
        })
    }

    pub fn endpoint(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn set_faults(&self, faults: Faults) {
        *lock(&self.shared.faults) = faults;
    }

    pub fn set_rules(&self, rules: impl Into<Vec<Rule>>) {
        self.set_faults(Faults {
            rules: rules.into(),
            ..Faults::default()
        });
    }

    pub fn put(&self, key: &str, data: impl Into<Bytes>) {
        let headers = BTreeMap::from([("content-type".to_owned(), "text/plain".to_owned())]);
        self.put_object(key, Object::new(data.into(), headers));
    }

    pub fn put_object(&self, key: &str, object: Object) {
        lock(&self.shared.store)
            .objects
            .insert(key.to_owned(), object);
    }

    pub fn object(&self, key: &str) -> Option<Object> {
        lock(&self.shared.store).objects.get(key).cloned()
    }

    pub fn keys(&self) -> Vec<String> {
        lock(&self.shared.store).objects.keys().cloned().collect()
    }

    pub fn unfinished_uploads(&self) -> usize {
        lock(&self.shared.store).uploads.len()
    }

    /// The operations so far, in order.
    pub fn log(&self) -> Vec<String> {
        lock(&self.shared.log).clone()
    }

    pub fn count(&self, operation: &str) -> usize {
        self.log().iter().filter(|name| *name == operation).count()
    }

    pub fn clear_log(&self) {
        lock(&self.shared.log).clear();
    }
}

async fn serve(shared: Arc<Shared>, request: Request<Incoming>) -> Result<Response<Body>, Dropped> {
    let (parts, body) = request.into_parts();
    if parts.uri.path() == "/-/faults" {
        return Ok(control(&shared, &parts, body).await);
    }
    let query = parts.uri.query().unwrap_or_default().to_owned();
    let operation = operation(&parts, &query);
    // Logged last, so that a test that waits for the log entry knows that the fault was taken.
    let fault = lock(&shared.faults).next(operation);
    lock(&shared.log).push(operation.to_owned());
    match &fault {
        Some(Fault::Delay { milliseconds }) => {
            tokio::time::sleep(Duration::from_millis(*milliseconds)).await;
        }
        Some(Fault::Drop) => return Err(drop_connection(body).await),
        Some(Fault::Error { status, code }) => {
            // Read everything, so that the client can take the answer.
            let _ = body.collect().await;
            return Ok(error(*status, code, &parts));
        }
        _ => {}
    }
    if let Err(code) = signature::check(&parts, ACCESS_KEY, SECRET_KEY) {
        let _ = body.collect().await;
        return Ok(error(403, code, &parts));
    }
    let Some(data) = receive(&shared, body).await else {
        return Err(Dropped);
    };
    let path = parts.uri.path().trim_start_matches('/');
    let (bucket, key) = path.split_once('/').unwrap_or((path, ""));
    if bucket != BUCKET {
        return Ok(error(404, "NoSuchBucket", &parts));
    }
    let context = Context {
        shared: &shared,
        parts: &parts,
        query: &query,
        key: query::decode(key),
        fault: fault.clone(),
    };
    let response = match context.run(operation, data) {
        Ok(response) => response,
        Err((status, code)) => error(status, code, &parts),
    };
    if fault == Some(Fault::LoseAnswer) {
        return Err(Dropped);
    }
    Ok(response)
}

impl std::fmt::Debug for Dropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the connection was dropped on purpose")
    }
}

impl std::fmt::Display for Dropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Dropped {}

async fn drop_connection(mut body: Incoming) -> Dropped {
    let _ = body.frame().await;
    Dropped
}

async fn control(shared: &Shared, parts: &Parts, body: Incoming) -> Response<Body> {
    if parts.method == Method::PUT {
        let data = body.collect().await.map(|body| body.to_bytes());
        match serde_json::from_slice(&data.unwrap_or_default()) {
            Ok(faults) => *lock(&shared.faults) = faults,
            Err(error) => return plain(StatusCode::BAD_REQUEST, error.to_string()),
        }
    }
    let json = serde_json::to_string_pretty(&*lock(&shared.faults)).unwrap_or_default();
    plain(StatusCode::OK, json)
}

fn operation(parts: &Parts, query: &str) -> &'static str {
    let has = |name| query::get(query, name).is_some();
    let is_object = parts.uri.path().trim_start_matches('/').contains('/')
        && !parts.uri.path().ends_with(&format!("/{BUCKET}/"));
    let is_copy = parts.headers.contains_key("x-amz-copy-source");
    match (parts.method.as_str(), is_object) {
        ("GET", false) => "ListObjectsV2",
        ("POST", false) if has("delete") => "DeleteObjects",
        ("GET", true) if has("uploadId") => "ListParts",
        ("GET", true) => "GetObject",
        ("HEAD", true) => "HeadObject",
        ("PUT", true) if has("uploadId") && is_copy => "UploadPartCopy",
        ("PUT", true) if has("uploadId") => "UploadPart",
        ("PUT", true) if is_copy => "CopyObject",
        ("PUT", true) => "PutObject",
        ("POST", true) if has("uploads") => "CreateMultipartUpload",
        ("POST", true) if has("uploadId") => "CompleteMultipartUpload",
        ("DELETE", true) if has("uploadId") => "AbortMultipartUpload",
        ("DELETE", true) => "DeleteObject",
        _ => "Unknown",
    }
}

async fn receive(shared: &Shared, mut body: Incoming) -> Option<Bytes> {
    let mut data = BytesMut::new();
    while let Some(frame) = body.frame().await {
        if let Ok(chunk) = frame.ok()?.into_data() {
            let pause = lock(&shared.faults).time_for(chunk.len());
            if let Some(pause) = pause {
                tokio::time::sleep(pause).await;
            }
            data.extend_from_slice(&chunk);
        }
    }
    Some(data.freeze())
}

struct Context<'a> {
    shared: &'a Arc<Shared>,
    parts: &'a Parts,
    query: &'a str,
    key: String,
    fault: Option<Fault>,
}

type Answer = Result<Response<Body>, (u16, &'static str)>;

impl Context<'_> {
    fn parameter(&self, name: &str) -> Option<String> {
        query::get(self.query, name)
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.parts.headers.get(name)?.to_str().ok()
    }

    fn run(&self, operation: &str, data: Bytes) -> Answer {
        match operation {
            "ListObjectsV2" => Ok(self.list()),
            "HeadObject" => self.head(),
            "GetObject" => self.get(),
            "PutObject" => {
                self.check_absent()?;
                let object = Object::new(data, self.stored_headers());
                let etag = self.reported(&object.etag);
                lock(&self.shared.store)
                    .objects
                    .insert(self.key.clone(), object);
                Ok(with_etag(plain(StatusCode::OK, String::new()), &etag))
            }
            "CopyObject" => self.copy(),
            "DeleteObject" => {
                lock(&self.shared.store).objects.remove(&self.key);
                Ok(plain(StatusCode::NO_CONTENT, String::new()))
            }
            "DeleteObjects" => Ok(self.delete_many(&data)),
            "CreateMultipartUpload" => {
                let headers = self.stored_headers();
                let id = lock(&self.shared.store).begin(self.key.clone(), headers);
                Ok(xml(format!(
                    "<InitiateMultipartUploadResult><UploadId>{}</UploadId></InitiateMultipartUploadResult>",
                    escape(&id)
                )))
            }
            "UploadPart" => {
                let etag = self.add_part(data)?;
                Ok(with_etag(plain(StatusCode::OK, String::new()), &etag))
            }
            "UploadPartCopy" => {
                let source = self.copy_source()?;
                let range = self.header("x-amz-copy-source-range").unwrap_or_default();
                let (start, end) =
                    parse_range(range, source.data.len()).ok_or((416, "InvalidRange"))?;
                let etag = self.add_part(source.data.slice(start..end))?;
                Ok(xml(format!(
                    "<CopyPartResult><ETag>{}</ETag></CopyPartResult>",
                    escape(&etag)
                )))
            }
            "ListParts" => self.list_parts(),
            "CompleteMultipartUpload" => {
                let text = String::from_utf8_lossy(&data);
                let list: Vec<(u32, String)> = elements(&text, "Part")
                    .filter_map(|part| {
                        let number = elements(part, "PartNumber").next()?.parse().ok()?;
                        Some((number, unescape(elements(part, "ETag").next()?)))
                    })
                    .collect();
                let id = self.parameter("uploadId").unwrap_or_default();
                if lock(&self.shared.store).uploads.contains_key(&id)
                    && let Err(error) = self.check_absent()
                {
                    // R2 drops the whole upload in this case.
                    lock(&self.shared.store).uploads.remove(&id);
                    return Err(error);
                }
                let etag = lock(&self.shared.store)
                    .complete(&id, &list)
                    .map_err(|code| (if code == "NoSuchUpload" { 404 } else { 400 }, code))?;
                Ok(xml(format!(
                    "<CompleteMultipartUploadResult><ETag>{}</ETag></CompleteMultipartUploadResult>",
                    escape(&self.reported(&etag))
                )))
            }
            "AbortMultipartUpload" => {
                let id = self.parameter("uploadId").unwrap_or_default();
                match lock(&self.shared.store).uploads.remove(&id) {
                    Some(_) => Ok(plain(StatusCode::NO_CONTENT, String::new())),
                    None => Err((404, "NoSuchUpload")),
                }
            }
            _ => Err((501, "NotImplemented")),
        }
    }

    fn reported(&self, etag: &str) -> String {
        if self.fault == Some(Fault::WrongEtag) {
            "\"00000000000000000000000000000000\"".to_owned()
        } else {
            etag.to_owned()
        }
    }

    fn stored_headers(&self) -> BTreeMap<String, String> {
        const KEPT: [&str; 5] = [
            "content-type",
            "cache-control",
            "content-disposition",
            "content-encoding",
            "content-language",
        ];
        self.parts
            .headers
            .iter()
            .filter(|(name, _)| {
                KEPT.contains(&name.as_str()) || name.as_str().starts_with("x-amz-meta-")
            })
            .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_owned())))
            .collect()
    }

    fn object(&self) -> Result<Object, (u16, &'static str)> {
        let store = lock(&self.shared.store);
        store
            .objects
            .get(&self.key)
            .cloned()
            .ok_or((404, "NoSuchKey"))
    }

    fn describe(&self, object: &Object) -> hyper::http::response::Builder {
        let mut response = Response::builder()
            .header(header::ETAG, self.reported(&object.etag))
            .header(
                header::LAST_MODIFIED,
                object
                    .modified
                    .format("%a, %d %b %Y %H:%M:%S GMT")
                    .to_string(),
            );
        for (name, value) in &object.headers {
            response = response.header(name, value);
        }
        response
    }

    fn head(&self) -> Answer {
        let object = self.object()?;
        let length = object.data.len() - usize::from(self.fault == Some(Fault::WrongLength));
        let response = self
            .describe(&object)
            .header(header::CONTENT_LENGTH, length);
        Ok(response.body(empty()).expect("the response is valid"))
    }

    fn get(&self) -> Answer {
        let object = self.object()?;
        let total = object.data.len();
        let range = self.header("range");
        let (start, end) = match range {
            Some(range) => parse_range(range, total).ok_or((416, "InvalidRange"))?,
            None => (0, total),
        };
        let data = object.data.slice(start..end);
        let mut response = self
            .describe(&object)
            .header(header::CONTENT_LENGTH, data.len());
        if range.is_some() {
            response = response.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{}/{total}", end - 1),
            );
        }
        let cut = usize::from(self.fault == Some(Fault::WrongLength));
        let data = data.slice(..data.len() - cut.min(data.len()));
        Ok(response
            .body(self.send(data))
            .expect("the response is valid"))
    }

    /// Sends in pieces, at the configured speed.
    fn send(&self, data: Bytes) -> Body {
        let (mut sender, body) = Channel::new(1);
        let shared = self.shared.clone();
        tokio::spawn(async move {
            for chunk in data.chunks(64 * 1024) {
                let pause = lock(&shared.faults).time_for(chunk.len());
                if let Some(pause) = pause {
                    tokio::time::sleep(pause).await;
                }
                if sender
                    .send_data(Bytes::copy_from_slice(chunk))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        Either::Right(body)
    }

    /// Applies `If-None-Match: *`.
    fn check_absent(&self) -> Result<(), (u16, &'static str)> {
        let is_taken = lock(&self.shared.store).objects.contains_key(&self.key);
        if self.header("if-none-match") == Some("*") && is_taken {
            return Err((412, "PreconditionFailed"));
        }
        Ok(())
    }

    fn copy_source(&self) -> Result<Object, (u16, &'static str)> {
        let source = query::decode(self.header("x-amz-copy-source").unwrap_or_default());
        let source = source.trim_start_matches('/');
        let key = source
            .strip_prefix(&format!("{BUCKET}/"))
            .ok_or((404, "NoSuchBucket"))?;
        let store = lock(&self.shared.store);
        let object = store.objects.get(key).cloned().ok_or((404, "NoSuchKey"))?;
        match self.header("x-amz-copy-source-if-match") {
            Some(etag) if etag.trim_matches('"') != object.etag.trim_matches('"') => {
                Err((412, "PreconditionFailed"))
            }
            _ => Ok(object),
        }
    }

    fn copy(&self) -> Answer {
        let mut object = self.copy_source()?;
        object.modified = chrono::Utc::now();
        let etag = self.reported(&object.etag);
        lock(&self.shared.store)
            .objects
            .insert(self.key.clone(), object);
        Ok(xml(format!(
            "<CopyObjectResult><ETag>{}</ETag></CopyObjectResult>",
            escape(&etag)
        )))
    }

    fn add_part(&self, data: Bytes) -> Result<String, (u16, &'static str)> {
        let id = self.parameter("uploadId").unwrap_or_default();
        let number = self.parameter("partNumber").and_then(|n| n.parse().ok());
        let number = number.ok_or((400, "InvalidArgument"))?;
        let etag = self.reported(&store::etag(&data));
        let mut store = lock(&self.shared.store);
        let upload = store.uploads.get_mut(&id).ok_or((404, "NoSuchUpload"))?;
        upload.parts.insert(number, (data, etag.clone()));
        Ok(etag)
    }

    fn list_parts(&self) -> Answer {
        let id = self.parameter("uploadId").unwrap_or_default();
        let marker: u32 = self
            .parameter("part-number-marker")
            .and_then(|m| m.parse().ok())
            .unwrap_or(0);
        let limit: usize = self
            .parameter("max-parts")
            .and_then(|m| m.parse().ok())
            .unwrap_or(1000);
        let store = lock(&self.shared.store);
        let upload = store.uploads.get(&id).ok_or((404, "NoSuchUpload"))?;
        let after: Vec<_> = upload.parts.range(marker + 1..).collect();
        let page = &after[..limit.min(after.len())];
        let mut text = format!(
            "<ListPartsResult><IsTruncated>{}</IsTruncated>",
            page.len() < after.len()
        );
        if let Some((number, _)) = page.last() {
            let _ = write!(
                text,
                "<NextPartNumberMarker>{number}</NextPartNumberMarker>"
            );
        }
        for (number, (data, etag)) in page {
            let _ = write!(
                text,
                "<Part><PartNumber>{number}</PartNumber><ETag>{}</ETag><Size>{}</Size></Part>",
                escape(etag),
                data.len()
            );
        }
        text.push_str("</ListPartsResult>");
        Ok(xml(text))
    }

    fn delete_many(&self, data: &Bytes) -> Response<Body> {
        let text = String::from_utf8_lossy(data);
        let mut store = lock(&self.shared.store);
        let mut answer = "<DeleteResult>".to_owned();
        for key in elements(&text, "Key").map(unescape) {
            // A key for tests of objects that cannot be deleted.
            if key.contains("locked") {
                let _ = write!(
                    answer,
                    "<Error><Key>{}</Key><Code>AccessDenied</Code><Message>Locked.</Message></Error>",
                    escape(&key)
                );
            } else {
                store.objects.remove(&key);
                let _ = write!(answer, "<Deleted><Key>{}</Key></Deleted>", escape(&key));
            }
        }
        answer.push_str("</DeleteResult>");
        xml(answer)
    }

    fn list(&self) -> Response<Body> {
        let prefix = self.parameter("prefix").unwrap_or_default();
        let delimiter = self.parameter("delimiter").unwrap_or_default();
        let limit: usize = self
            .parameter("max-keys")
            .and_then(|m| m.parse().ok())
            .unwrap_or(1000);
        let after = self.parameter("continuation-token").unwrap_or_default();
        let after = after.strip_prefix("after:").unwrap_or_default();

        let store = lock(&self.shared.store);
        let mut entries: Vec<(String, Option<&Object>)> = Vec::new();
        for (key, object) in store
            .objects
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix))
        {
            let rest = &key[prefix.len()..];
            let folder = (!delimiter.is_empty())
                .then(|| rest.find(&delimiter))
                .flatten();
            let entry = match folder {
                Some(end) => (format!("{prefix}{}", &rest[..end + delimiter.len()]), None),
                None => (key.clone(), Some(object)),
            };
            if entry.0.as_str() > after && entries.last().is_none_or(|last| last.0 != entry.0) {
                entries.push(entry);
            }
        }
        let is_truncated = entries.len() > limit;
        entries.truncate(limit);
        let mut text = format!(
            "<ListBucketResult><Name>{BUCKET}</Name><KeyCount>{}</KeyCount><IsTruncated>{is_truncated}</IsTruncated>",
            entries.len()
        );
        if let Some((last, _)) = entries.last().filter(|_| is_truncated) {
            let _ = write!(
                text,
                "<NextContinuationToken>after:{}</NextContinuationToken>",
                escape(last)
            );
        }
        for (key, object) in entries {
            let key = escape(&key);
            let _ = match object {
                None => write!(
                    text,
                    "<CommonPrefixes><Prefix>{key}</Prefix></CommonPrefixes>"
                ),
                Some(object) => write!(
                    text,
                    "<Contents><Key>{key}</Key><LastModified>{}</LastModified><ETag>{}</ETag><Size>{}</Size></Contents>",
                    object.modified.to_rfc3339_opts(SecondsFormat::Millis, true),
                    escape(&object.etag),
                    object.data.len()
                ),
            };
        }
        text.push_str("</ListBucketResult>");
        xml(text)
    }
}

/// The bytes of "bytes=0-9" as a start and an end that is not included.
fn parse_range(range: &str, length: usize) -> Option<(usize, usize)> {
    let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
    let start: usize = start.parse().ok()?;
    let end = end
        .parse()
        .map_or(length, |end: usize| (end + 1).min(length));
    (start < end).then_some((start, end))
}

fn elements<'a>(text: &'a str, name: &str) -> impl Iterator<Item = &'a str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    text.split(&open)
        .skip(1)
        .filter_map(move |rest| rest.split_once(&close).map(|(inner, _)| inner))
        .collect::<Vec<_>>()
        .into_iter()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn empty() -> Body {
    Either::Left(Full::default())
}

fn plain(status: StatusCode, text: String) -> Response<Body> {
    let mut response = Response::new(Either::Left(Full::new(text.into())));
    *response.status_mut() = status;
    response
}

fn xml(text: String) -> Response<Body> {
    let text = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>{text}");
    let mut response = plain(StatusCode::OK, text);
    let xml = header::HeaderValue::from_static("application/xml");
    response.headers_mut().insert(header::CONTENT_TYPE, xml);
    response
}

fn with_etag(mut response: Response<Body>, etag: &str) -> Response<Body> {
    if let Ok(value) = etag.parse() {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}

fn error(status: u16, code: &str, parts: &Parts) -> Response<Body> {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    // An answer to HEAD has no body, so it also has no code.
    if parts.method == Method::HEAD {
        return plain(status, String::new());
    }
    let mut response = xml(format!(
        "<Error><Code>{code}</Code><Message>Fake R2 says {code}.</Message></Error>"
    ));
    *response.status_mut() = status;
    response
}
