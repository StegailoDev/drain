//! As much of HTTP/1.1 as S3 needs.

use super::{Limit, PATIENCE};
use crate::error::{Error, Result, bail, err};
use crate::event::Ctx;
use crate::net::Stream;
use crate::source::Tls;
use std::io::{BufRead, BufReader, Read, Write};

/// Longest head of an answer.
const HEAD: u64 = 64 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    /// `https://host:9000/path`, or without the scheme.
    pub fn parse(text: &str) -> Result<Self> {
        let wrong = || err!(Usage, "{text} is no address of a storage");
        let (tls, rest) = match text.split_once("://") {
            None => (true, text),
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (true, rest),
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (false, rest),
            _ => return Err(wrong()),
        };
        let (authority, path) = match rest.find('/') {
            Some(at) => rest.split_at(at),
            None => (rest, ""),
        };
        let usual = if tls { 443 } else { 80 };
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !port.ends_with(']') => {
                (host, port.parse().map_err(|_| wrong())?)
            }
            _ => (authority, usual),
        };
        if host.is_empty() || host.contains(['@', '?', '#', ' ']) {
            return Err(wrong());
        }
        Ok(Self {
            tls,
            host: host.into(),
            port,
            path: path.trim_end_matches('/').into(),
        })
    }

    pub fn authority(&self) -> String {
        match (self.tls, self.port) {
            (true, 443) | (false, 80) => self.host.clone(),
            _ => format!("{}:{}", self.host, self.port),
        }
    }
}

pub struct Answer {
    pub status: u16,
    /// Names in lower case.
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Whether the connection can be used again.
    pub stays: bool,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(n, _)| n == name);
        found.map(|(_, value)| value.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

pub type Connection = BufReader<Stream>;

pub fn connect(url: &Url, ctx: &Ctx) -> Result<Connection> {
    let host = url.host.trim_matches(['[', ']']);
    let mut stream = match url.tls {
        true => Stream::tls(host, url.port, host, &Tls::default(), ctx)?,
        false => Stream::tcp(host, url.port, ctx)?,
    };
    stream.patience = Some(PATIENCE);
    Ok(BufReader::with_capacity(64 << 10, stream))
}

pub struct Request<'a> {
    pub method: &'a str,
    /// Encoded, with the query.
    pub target: &'a str,
    pub host: &'a str,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
}

fn line(from: &mut impl BufRead) -> Result<String> {
    let mut line = Vec::new();
    from.take(HEAD).read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        bail!(Connection, "the connection was closed");
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    String::from_utf8(line).map_err(|_| err!(Connection, "an answer that is not HTTP"))
}

/// Sends a request and reads the answer, of which the body has `most` bytes at the most.
pub fn exchange(
    connection: &mut Connection,
    request: &Request,
    most: usize,
    limit: &Limit,
    ctx: &Ctx,
) -> Result<Answer> {
    let mut head = format!("{} {} HTTP/1.1\r\n", request.method, request.target);
    head += &format!("host: {}\r\nuser-agent: drain\r\n", request.host);
    for (name, value) in request.headers {
        if value.contains(['\r', '\n']) {
            bail!(Usage, "{name} has more than one line");
        }
        head += &format!("{name}: {value}\r\n");
    }
    if !request.body.is_empty() || matches!(request.method, "PUT" | "POST") {
        head += &format!("content-length: {}\r\n", request.body.len());
    }
    head += "\r\n";
    let out = connection.get_mut();
    out.write_all(head.as_bytes())?;
    for piece in request.body.chunks(64 << 10) {
        limit.take(piece.len(), ctx)?;
        out.write_all(piece)?;
    }
    out.flush()?;
    answer(connection, request.method == "HEAD", most, &mut |n| {
        limit.take(n, ctx)
    })
}

fn answer(
    from: &mut impl BufRead,
    only_head: bool,
    most: usize,
    take: &mut dyn FnMut(usize) -> Result<()>,
) -> Result<Answer> {
    let (status, headers, old) = loop {
        let first = line(from)?;
        let status = first.split(' ').nth(1).and_then(|s| s.parse::<u16>().ok());
        let Some(status) = status.filter(|_| first.starts_with("HTTP/1.")) else {
            bail!(Connection, "an answer that is not HTTP");
        };
        let (mut headers, mut size) = (Vec::new(), 0);
        loop {
            let line = line(from)?;
            size += line.len() as u64;
            if line.is_empty() {
                break;
            }
            let Some((name, value)) = line.split_once(':').filter(|_| size < HEAD) else {
                bail!(Connection, "an answer that is not HTTP");
            };
            headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
        }
        // Something before the answer itself.
        if status >= 200 {
            break (status, headers, first.starts_with("HTTP/1.0"));
        }
    };
    let mut answer = Answer {
        status,
        headers,
        body: Vec::new(),
        stays: !old,
    };
    let has = |name: &str, what: &str| {
        let value = answer.header(name);
        value.is_some_and(|v| v.to_ascii_lowercase().contains(what))
    };
    let (closes, chunked) = (
        has("connection", "close"),
        has("transfer-encoding", "chunked"),
    );
    answer.stays &= !closes;
    if only_head || status == 204 || status == 304 {
        return Ok(answer);
    }
    let mut body = Vec::new();
    let mut read = |from: &mut dyn BufRead, mut left: usize| -> Result<()> {
        if left > most - body.len() {
            bail!(Connection, "an answer that is too long");
        }
        while left > 0 {
            let start = body.len();
            body.resize(start + left.min(64 << 10), 0);
            let n = from.read(&mut body[start..])?;
            body.truncate(start + n);
            if n == 0 {
                bail!(Connection, "the connection broke");
            }
            left -= n;
            take(n)?;
        }
        Ok(())
    };
    let length = answer.header("content-length").map(str::parse::<usize>);
    if chunked {
        loop {
            let size = line(from)?;
            let size = size.split(';').next().unwrap_or_default().trim();
            let size = usize::from_str_radix(size, 16)
                .map_err(|_| err!(Connection, "an answer that is not HTTP"))?;
            if size == 0 {
                while !line(from)?.is_empty() {}
                break;
            }
            read(from, size)?;
            line(from)?;
        }
    } else if let Some(length) = length {
        let length = length.map_err(|_| err!(Connection, "an answer that is not HTTP"))?;
        read(from, length)?;
    } else {
        answer.stays = false;
        let n = from.take(most as u64 + 1).read_to_end(&mut body)?;
        if n > most {
            bail!(Connection, "an answer that is too long");
        }
    }
    answer.body = body;
    Ok(answer)
}

/// Whether the same request may work a little later.
pub fn is_temporary(e: &Error) -> bool {
    e.kind() == crate::ErrorKind::Connection
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str, most: usize) -> Result<Answer> {
        answer(&mut text.as_bytes(), false, most, &mut |_| Ok(()))
    }

    #[test]
    fn reads_answers() {
        let a = read(
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nETag: \"x\"\r\n\r\nabcd",
            9,
        )
        .unwrap();
        assert_eq!((a.status, &a.body[..], a.stays), (200, &b"abc"[..], true));
        assert_eq!(a.header("etag"), Some("\"x\""));
        let chunks = "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 206 X\r\nTransfer-Encoding: chunked\r\n\r\n\
                      2\r\nab\r\n1;x=y\r\nc\r\n0\r\n\r\n";
        let a = read(chunks, 9).unwrap();
        assert_eq!((a.status, &a.body[..]), (206, &b"abc"[..]));
        let a = read("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nabc", 3).unwrap();
        assert_eq!((&a.body[..], a.stays), (&b"abc"[..], false));
        for bad in [
            "",
            "HTTP/1.1 200 OK\r\n",
            "SSH-2.0-x\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 30\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nContent-Length: 99999999999999999999\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nabc",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n-1\r\nabc",
            "HTTP/1.1 200 OK\r\n\r\nabcdefghijk",
        ] {
            assert!(read(bad, 9).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_addresses() {
        let url = Url::parse("http://localhost:9000/base/").unwrap();
        assert_eq!((url.tls, url.port, &url.path[..]), (false, 9000, "/base"));
        assert_eq!(url.authority(), "localhost:9000");
        assert_eq!(Url::parse("s3.x.org").unwrap().authority(), "s3.x.org");
        let six = Url::parse("https://[::1]:443").unwrap();
        assert_eq!((&six.host[..], six.port), ("[::1]", 443));
        assert_eq!(Url::parse("https://[::1]").unwrap().port, 443);
        for bad in ["ftp://x", "http://", "http://a@b", "x:port"] {
            assert!(Url::parse(bad).is_err(), "{bad}");
        }
    }
}
