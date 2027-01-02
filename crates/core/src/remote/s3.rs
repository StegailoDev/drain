//! Parts of objects in S3, and objects that are stored in parts while they are made.

use super::http::{self, Answer, Connection, Request, Url};
use super::{Limit, Upload, pause};
use crate::ErrorKind;
use crate::archive::read::ReadAt;
use crate::catalog::id_of;
use crate::error::{Error, Result, bail, err};
use crate::event::Ctx;
use crate::settings::Secret;
use crate::sys;
use ring::{digest, hmac};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// Longest answer that is not contents.
const ANSWER: usize = 1 << 20;
/// Parts have at least so many bytes, and all but the last one have the same size, as not
/// every storage takes others.
const PART: u64 = 16 << 20;
/// S3 has 10,000.
const MOST_PARTS: u64 = 9_000;
/// Bytes that are on their way at the same time, unless one part has more.
const ON_THE_WAY: usize = 64 << 20;
const LARGEST_PART: u64 = 4 << 30;

/// Keys that were given as settings. Those of dsync cannot be read.
#[derive(Clone, Debug, Default)]
pub struct Keys {
    pub access: Option<Secret>,
    pub secret: Option<Secret>,
    pub session: Option<Secret>,
}

struct Credentials {
    id: String,
    secret: String,
    token: Option<String>,
}

pub struct S3 {
    /// `None` for AWS.
    endpoint: Option<Url>,
    bucket: String,
    credentials: Option<Credentials>,
    region: Mutex<String>,
    /// Seconds that the clock of the server is ahead.
    skew: AtomicI64,
    idle: Mutex<Vec<Connection>>,
    retries: u32,
    limit: Arc<Limit>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hex(data: impl AsRef<[u8]>) -> String {
    data.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(data: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, data))
}

fn encode(text: &str, slashes: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            b'/' if slashes => out.push('/'),
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}

/// The text of the first element with this name.
fn element(xml: &str, name: &str) -> Option<String> {
    let start = xml.find(&format!("<{name}>"))? + name.len() + 2;
    let end = start + xml[start..].find(&format!("</{name}>"))?;
    let text = xml[start..end]
        .replace("&quot;", "\"")
        .replace("&#34;", "\"");
    let text = text.replace("&lt;", "<").replace("&gt;", ">");
    Some(text.replace("&apos;", "'").replace("&amp;", "&"))
}

/// The settings below `[name]`.
fn section(ini: &str, name: &str, found: &mut HashMap<String, String>) {
    let mut inside = false;
    for line in ini.lines() {
        let trimmed = line.trim();
        if let Some(header) = trimmed.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = header.split_whitespace().eq(name.split_whitespace());
        } else if inside
            && !line.starts_with([' ', '\t', '#', ';'])
            && let Some((key, value)) = trimmed.split_once('=')
        {
            found.insert(key.trim().to_ascii_lowercase(), value.trim().into());
        }
    }
}

/// What has to be signed, besides the headers.
struct Signed<'a> {
    method: &'a str,
    path: &'a str,
    query: &'a str,
    payload: &'a str,
    region: &'a str,
    host: &'a str,
    time: i64,
}

/// Adds what proves who sends a request (AWS Signature Version 4).
fn sign(keys: &Credentials, request: &Signed, headers: &mut Vec<(String, String)>) {
    let time = id_of(request.time);
    headers.push(("x-amz-content-sha256".into(), request.payload.into()));
    headers.push(("x-amz-date".into(), time.clone()));
    if let Some(token) = &keys.token {
        headers.push(("x-amz-security-token".into(), token.clone()));
    }
    let mut signed: Vec<_> = headers.iter().map(|(n, v)| (&n[..], v.trim())).collect();
    signed.push(("host", request.host));
    signed.sort_unstable();
    let names: Vec<_> = signed.iter().map(|(name, _)| *name).collect();
    let names = names.join(";");
    let lines: String = signed.iter().map(|(n, v)| format!("{n}:{v}\n")).collect();
    let canonical = format!(
        "{}\n{}\n{}\n{lines}\n{names}\n{}",
        request.method, request.path, request.query, request.payload
    );
    let day = &time[..8];
    let scope = format!("{day}/{}/s3/aws4_request", request.region);
    let what = sha256(canonical.as_bytes());
    let mac = |key: &[u8], data: &str| {
        hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data.as_bytes())
    };
    let mut key = mac(format!("AWS4{}", keys.secret).as_bytes(), day);
    for part in [request.region, "s3", "aws4_request"] {
        key = mac(key.as_ref(), part);
    }
    let text = format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{what}");
    let signature = hex(mac(key.as_ref(), &text));
    let value = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={signature}",
        keys.id
    );
    headers.push(("authorization".into(), value));
}

/// `Fri, 01 Jan 2027 00:00:00 GMT`, in seconds since 1970.
fn date(text: &str) -> Option<i64> {
    const MONTHS: &str = "JanFebMarAprMayJunJulAugSepOctNovDec";
    let mut words = text.split_whitespace().skip(1);
    let day = words.next()?.parse().ok()?;
    let month = MONTHS.find(words.next()?)? as i64 / 3 + 1;
    let year = words.next()?.parse().ok()?;
    let mut clock = words.next()?.split(':').map(|n| n.parse::<i64>().ok());
    let (h, m, s) = (clock.next()??, clock.next()??, clock.next()??);
    Some(sys::days(year, month, day) * 86400 + h * 3600 + m * 60 + s)
}

struct Call<'a> {
    method: &'a str,
    key: &'a str,
    query: &'a [(&'a str, &'a str)],
    headers: &'a [(String, String)],
    body: &'a [u8],
    /// Bytes that the answer may have.
    most: usize,
}

impl S3 {
    /// With keys and settings from the same places as dsync and the tools of AWS.
    pub fn new(bucket: &str, cfg: &dsync::Config, given: &Keys, limit: Arc<Limit>) -> Result<Self> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let profile = cfg.s3_profile.as_deref();
        let named = profile.map(str::to_string).or_else(|| var("AWS_PROFILE"));
        let name = named.unwrap_or_else(|| "default".into());
        let read = |file: &str, name: &str| {
            let path = var(name).map(PathBuf::from).or_else(|| {
                let home = var("HOME").or_else(|| var("USERPROFILE"))?;
                Some(PathBuf::from(home).join(".aws").join(file))
            });
            path.and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default()
        };
        let mut values = HashMap::new();
        let config = read("config", "AWS_CONFIG_FILE");
        section(&config, &name, &mut values);
        section(&config, &format!("profile {name}"), &mut values);
        let secrets = read("credentials", "AWS_SHARED_CREDENTIALS_FILE");
        section(&secrets, &name, &mut values);
        // What was asked for comes first.
        let setting = |vars: &[&str], name: &str| {
            let from_vars = || vars.iter().find_map(|name| var(name));
            let from_files = || values.get(name).cloned();
            match profile {
                Some(_) => from_files().or_else(from_vars),
                None => from_vars().or_else(from_files),
            }
        };
        let from_vars = || {
            Some(Credentials {
                id: var("AWS_ACCESS_KEY_ID")?,
                secret: var("AWS_SECRET_ACCESS_KEY")?,
                token: var("AWS_SESSION_TOKEN"),
            })
        };
        let from_files = || {
            Some(Credentials {
                id: values.get("aws_access_key_id")?.clone(),
                secret: values.get("aws_secret_access_key")?.clone(),
                token: values.get("aws_session_token").cloned(),
            })
        };
        let credentials = match (&given.access, &given.secret) {
            (Some(id), Some(secret)) => Some(Credentials {
                id: id.expose().into(),
                secret: secret.expose().into(),
                token: given.session.as_ref().map(|t| t.expose().into()),
            }),
            _ if profile.is_some() => from_files().or_else(from_vars),
            _ => from_vars().or_else(from_files),
        };
        let endpoint = cfg
            .s3_endpoint
            .clone()
            .or_else(|| setting(&["AWS_ENDPOINT_URL_S3", "AWS_ENDPOINT_URL"], "endpoint_url"));
        let region = cfg
            .s3_region
            .clone()
            .or_else(|| setting(&["AWS_REGION", "AWS_DEFAULT_REGION"], "region"));
        Ok(Self {
            endpoint: endpoint.as_deref().map(Url::parse).transpose()?,
            bucket: bucket.into(),
            credentials,
            region: Mutex::new(region.unwrap_or_else(|| "us-east-1".into())),
            skew: AtomicI64::new(0),
            idle: Mutex::default(),
            retries: cfg.retries,
            limit,
        })
    }

    fn url(&self, region: &str, key: &str) -> Url {
        let (bucket, key) = (&self.bucket, encode(key, true));
        if let Some(endpoint) = &self.endpoint {
            return Url {
                path: format!("{}/{bucket}/{key}", endpoint.path),
                ..endpoint.clone()
            };
        }
        let suffix = match region.starts_with("cn-") {
            true => "amazonaws.com.cn",
            false => "amazonaws.com",
        };
        // The certificate does not cover names with more dots.
        let (host, path) = match bucket.contains('.') {
            true => (format!("s3.{region}.{suffix}"), format!("/{bucket}/{key}")),
            false => (format!("{bucket}.s3.{region}.{suffix}"), format!("/{key}")),
        };
        Url {
            tls: true,
            host,
            port: 443,
            path,
        }
    }

    fn attempt(&self, connection: &mut Connection, call: &Call, ctx: &Ctx) -> Result<Answer> {
        let region = lock(&self.region).clone();
        let url = self.url(&region, call.key);
        let pairs = call.query.iter();
        let pairs = pairs.map(|(name, value)| (encode(name, false), encode(value, false)));
        let mut pairs: Vec<_> = pairs.collect();
        pairs.sort();
        let pairs: Vec<_> = pairs.iter().map(|(n, v)| format!("{n}={v}")).collect();
        let (query, host) = (pairs.join("&"), url.authority());
        let mut headers = call.headers.to_vec();
        if let Some(credentials) = &self.credentials {
            // The storage compares it, so this also is a checksum.
            let payload = sha256(call.body);
            let signed = Signed {
                method: call.method,
                path: &url.path,
                query: &query,
                payload: &payload,
                region: &region,
                host: &host,
                time: sys::now() + self.skew.load(Relaxed),
            };
            sign(credentials, &signed, &mut headers);
        }
        let target = match query.is_empty() {
            true => url.path,
            false => format!("{}?{query}", url.path),
        };
        let request = Request {
            method: call.method,
            target: &target,
            host: &host,
            headers: &headers,
            body: call.body,
        };
        http::exchange(connection, &request, call.most, &self.limit, ctx)
    }

    /// Learns from an error how to do better. Returns whether to try again.
    fn learn(&self, answer: &Answer, code: &str, body: &str) -> bool {
        let region = answer.header("x-amz-bucket-region").map(str::to_string);
        let region = region.or_else(|| element(body, "Region"));
        if let Some(region) = region.filter(|r| !r.is_empty()) {
            let mut current = lock(&self.region);
            if *current != region {
                *current = region;
                lock(&self.idle).clear();
                return true;
            }
        }
        if code == "RequestTimeTooSkewed"
            && self.skew.load(Relaxed) == 0
            && let Some(server) = answer.header("date").and_then(date)
        {
            self.skew.store(server - sys::now(), Relaxed);
            return true;
        }
        false
    }

    /// Sends a request. Tries again if that may help.
    fn call(&self, call: &Call, ctx: &Ctx) -> Result<Answer> {
        let mut failures = 0;
        loop {
            ctx.check()?;
            let idle = lock(&self.idle).pop();
            let used = idle.is_some();
            let connection = match idle {
                Some(connection) => Ok(connection),
                None => http::connect(&self.url(&lock(&self.region).clone(), ""), ctx),
            };
            let result = connection.and_then(|mut connection| {
                let answer = self.attempt(&mut connection, call, ctx)?;
                if answer.stays {
                    lock(&self.idle).push(connection);
                }
                Ok(answer)
            });
            let e = match result {
                Ok(answer) => {
                    let body = match answer.status {
                        200..=299 if answer.body.len() > 4096 => String::new(),
                        _ => answer.text(),
                    };
                    // Completing an upload can fail after it has begun to answer.
                    let failed = call.method == "POST" && body.contains("<Error>");
                    if matches!(answer.status, 200..=299) && !failed {
                        return Ok(answer);
                    }
                    let code = element(&body, "Code").unwrap_or_default();
                    let e = said(answer.status, &code, &body);
                    let again = self.learn(&answer, &code, &body);
                    let later = matches!(answer.status, 408 | 429 | 500 | 502 | 503 | 504);
                    match (again, later || failed) {
                        (true, _) if failures < 3 => {
                            failures += 1;
                            continue;
                        }
                        (_, true) => e,
                        _ => return Err(e),
                    }
                }
                // The server had closed it in the meantime.
                Err(e) if used && http::is_temporary(&e) => continue,
                Err(e) if http::is_temporary(&e) => e,
                Err(e) => return Err(e),
            };
            if failures >= self.retries {
                return Err(e);
            }
            pause(failures, ctx)?;
            failures += 1;
        }
    }
}

fn said(status: u16, code: &str, body: &str) -> Error {
    let message = element(body, "Message").unwrap_or_default();
    let e = match code {
        "" => err!(Other, "the storage answers with status {status}"),
        _ => err!(Other, "{code}: {message}"),
    };
    e.of(match (code, status) {
        ("AccessDenied", _) | (_, 401 | 403) => ErrorKind::PermissionDenied,
        ("NoSuchKey" | "NoSuchBucket" | "NoSuchUpload", _) | (_, 404) => ErrorKind::NotFound,
        ("QuotaExceeded", _) => ErrorKind::DiskFull,
        (_, 408 | 429 | 500..=599) => ErrorKind::Connection,
        _ => ErrorKind::Other,
    })
}

/// An object, read in parts.
pub struct Object {
    s3: Arc<S3>,
    key: String,
    size: u64,
    ctx: Ctx,
}

impl Object {
    pub fn new(s3: Arc<S3>, key: String, size: u64, ctx: Ctx) -> Self {
        Self { s3, key, size, ctx }
    }
}

impl ReadAt for Object {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let end = offset + buf.len() as u64;
        let call = Call {
            method: "GET",
            key: &self.key,
            query: &[],
            headers: &[("range".into(), format!("bytes={offset}-{}", end - 1))],
            body: &[],
            most: buf.len().max(ANSWER),
        };
        let answer = self.s3.call(&call, &self.ctx)?;
        // Without support for parts, it sends everything.
        if answer.status != 206 || answer.body.len() != buf.len() {
            let (got, size) = (answer.body.len(), buf.len());
            let status = answer.status;
            bail!(
                Other,
                "the storage sends {got} bytes instead of {size} ({status})"
            );
        }
        buf.copy_from_slice(&answer.body);
        Ok(())
    }
}

/// An object that is stored in parts.
pub struct ObjectUpload {
    s3: Arc<S3>,
    key: Arc<str>,
    id: Arc<str>,
    ctx: Ctx,
    part: usize,
    buf: Vec<u8>,
    size: u64,
    /// In order.
    running: VecDeque<JoinHandle<Result<String>>>,
    etags: Vec<String>,
    done: bool,
}

impl ObjectUpload {
    /// `expected` is about how large it will be at the most.
    pub fn new(s3: Arc<S3>, key: String, expected: u64, ctx: Ctx) -> Result<Self> {
        let part = (expected / MOST_PARTS).next_multiple_of(1 << 20);
        let call = Call {
            method: "POST",
            key: &key,
            query: &[("uploads", "")],
            headers: &[],
            body: &[],
            most: ANSWER,
        };
        let answer = s3.call(&call, &ctx)?;
        let Some(id) = element(&answer.text(), "UploadId") else {
            bail!(Other, "the storage begins no upload");
        };
        Ok(Self {
            s3,
            key: key.into(),
            id: id.into(),
            ctx,
            part: part.clamp(PART, LARGEST_PART) as usize,
            buf: Vec::new(),
            size: 0,
            running: VecDeque::new(),
            etags: Vec::new(),
            done: false,
        })
    }

    fn wait(&mut self, most: usize) -> Result<()> {
        while self.running.len() > most {
            if let Some(oldest) = self.running.pop_front() {
                self.etags.push(sys::join(oldest)?);
            }
        }
        Ok(())
    }

    fn send(&mut self) -> Result<()> {
        let at_once = (ON_THE_WAY / self.part).clamp(1, 4);
        self.wait(at_once - 1)?;
        let number = self.etags.len() + self.running.len() + 1;
        // Better parts of different sizes than none.
        if number as u64 == MOST_PARTS {
            self.part *= 16;
        }
        let body = std::mem::take(&mut self.buf);
        let (s3, key, id) = (self.s3.clone(), self.key.clone(), self.id.clone());
        let ctx = self.ctx.clone();
        self.running.push_back(sys::thread("upload", move || {
            let call = Call {
                method: "PUT",
                key: &key,
                query: &[("partNumber", &number.to_string()), ("uploadId", &id)],
                headers: &[],
                body: &body,
                most: ANSWER,
            };
            let answer = s3.call(&call, &ctx)?;
            let etag = answer.header("etag").map(str::to_string);
            etag.ok_or_else(|| err!(Other, "the storage has no ETag for a part"))
        })?);
        Ok(())
    }

    /// Whether all of it is there, whatever the storage has answered.
    fn is_there(&self) -> bool {
        let call = Call {
            method: "HEAD",
            key: &self.key,
            query: &[],
            headers: &[],
            body: &[],
            most: ANSWER,
        };
        let answer = self.s3.call(&call, &self.ctx);
        let size = answer
            .ok()
            .and_then(|a| a.header("content-length")?.parse().ok());
        size == Some(self.size)
    }
}

impl Write for ObjectUpload {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = data.len().min(self.part - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        self.size += n as u64;
        if self.buf.len() == self.part {
            self.send().map_err(Error::into_io)?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Upload for ObjectUpload {
    fn finish(&mut self) -> Result<()> {
        if !self.buf.is_empty() || self.size == 0 {
            self.send()?;
        }
        self.wait(0)?;
        let mut body = String::from("<CompleteMultipartUpload>");
        for (i, etag) in self.etags.iter().enumerate() {
            let etag = etag.replace('&', "&amp;").replace('<', "&lt;");
            let number = i + 1;
            body += &format!("<Part><PartNumber>{number}</PartNumber><ETag>{etag}</ETag></Part>");
        }
        body += "</CompleteMultipartUpload>";
        let call = Call {
            method: "POST",
            key: &self.key,
            query: &[("uploadId", &self.id)],
            headers: &[],
            body: body.as_bytes(),
            most: ANSWER,
        };
        if let Err(e) = self.s3.call(&call, &self.ctx)
            // The answer may have been lost, and then there is no such upload any more.
            && !(e.kind() == ErrorKind::NotFound && self.is_there())
        {
            return Err(e);
        }
        self.done = true;
        Ok(())
    }
}

impl Drop for ObjectUpload {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let _ = self.wait(0);
        while let Some(running) = self.running.pop_front() {
            let _ = running.join();
        }
        // Also if the job was stopped. What stays is removed some days later.
        let ctx = Ctx::new(
            Default::default(),
            Default::default(),
            Some(Duration::from_secs(20)),
        );
        lock(&self.s3.idle).clear();
        let call = Call {
            method: "DELETE",
            key: &self.key,
            query: &[("uploadId", &self.id)],
            headers: &[],
            body: &[],
            most: ANSWER,
        };
        let _ = self.s3.call(&call, &ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // From the documentation of Signature Version 4: "GET Bucket Lifecycle".
    #[test]
    fn signs_like_the_example() {
        let keys = Credentials {
            id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            token: None,
        };
        let request = Signed {
            method: "GET",
            path: "/",
            query: "lifecycle=",
            payload: &sha256(b""),
            region: "us-east-1",
            host: "examplebucket.s3.amazonaws.com",
            time: 1_369_353_600,
        };
        let mut headers = Vec::new();
        sign(&keys, &request, &mut headers);
        let (_, value) = headers.last().unwrap();
        let expected = "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543";
        assert!(value.ends_with(expected), "{value}");
    }

    #[test]
    fn small_things() {
        let xml = "<a><Code>X</Code><ETag>&quot;1&amp;2&quot;</ETag></a>";
        assert_eq!(element(xml, "ETag").as_deref(), Some("\"1&2\""));
        assert_eq!(element(xml, "Message"), None);
        assert_eq!(element("<Code>x", "Code"), None);
        assert_eq!(encode("a b/я+", true), "a%20b/%D1%8F%2B");
        assert_eq!(date("Fri, 24 May 2013 00:00:01 GMT"), Some(1_369_353_601));
        assert_eq!(date("yesterday"), None);
        let mut values = HashMap::new();
        let ini = "[default]\nregion = a\n# x = y\ns3 =\n  x = 1\n[profile two]\nRegion=b\n";
        section(ini, "profile  two", &mut values);
        assert_eq!((values.len(), &values["region"][..]), (1, "b"));
    }
}
