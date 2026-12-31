//! The protocol of Redis.

use crate::ErrorKind;
use crate::error::{Error, Result, bail, err};
use crate::net::Stream;
use std::io::{BufRead, BufReader, Read, Write};

/// What a server answers. Errors are errors of drain.
#[derive(Debug, PartialEq)]
pub enum Reply {
    Bytes(Vec<u8>),
    Number(i64),
    List(Vec<Reply>),
    Nothing,
}

impl Reply {
    pub fn bytes(self) -> Option<Vec<u8>> {
        match self {
            Self::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn number(self) -> Result<i64> {
        match self {
            Self::Number(n) => Ok(n),
            other => bail!(
                Incompatible,
                "the server answers {other:?} instead of a number"
            ),
        }
    }
}

pub struct Client {
    stream: BufReader<Stream>,
    /// Commands that have not been sent.
    queued: Vec<u8>,
}

/// Also how files with commands look.
pub fn write_command(out: &mut dyn Write, args: &[&[u8]]) -> std::io::Result<()> {
    write!(out, "*{}\r\n", args.len())?;
    for arg in args {
        write!(out, "${}\r\n", arg.len())?;
        out.write_all(arg)?;
        out.write_all(b"\r\n")?;
    }
    Ok(())
}

fn lost(e: std::io::Error) -> Error {
    match e.kind() {
        // A stopped job has its own reason.
        std::io::ErrorKind::Other => e.into(),
        std::io::ErrorKind::UnexpectedEof => {
            err!(Connection, "the server has closed the connection")
        }
        _ => Error::from(e).of(ErrorKind::Connection),
    }
}

/// A line without its end.
pub fn line(input: &mut dyn BufRead) -> std::io::Result<String> {
    let mut line = Vec::new();
    input.take(64 << 10).read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

impl Client {
    pub fn new(stream: Stream) -> Self {
        Self {
            stream: BufReader::with_capacity(256 << 10, stream),
            queued: Vec::new(),
        }
    }

    pub fn queue(&mut self, args: &[&[u8]]) -> Result<()> {
        Ok(write_command(&mut self.queued, args)?)
    }

    /// Bytes that wait to be sent.
    pub fn waiting(&self) -> usize {
        self.queued.len()
    }

    pub fn flush(&mut self) -> Result<()> {
        let stream = self.stream.get_mut();
        stream.write_all(&self.queued).map_err(lost)?;
        stream.flush().map_err(lost)?;
        self.queued.clear();
        Ok(())
    }

    pub fn send(&mut self, args: &[&str]) -> Result<()> {
        let args: Vec<&[u8]> = args.iter().map(|a| a.as_bytes()).collect();
        self.queue(&args)?;
        self.flush()
    }

    pub fn call(&mut self, args: &[&str]) -> Result<Reply> {
        self.send(args)?;
        self.reply()
    }

    pub fn text(&mut self, args: &[&str]) -> Result<String> {
        let reply = self.call(args)?.bytes().unwrap_or_default();
        Ok(String::from_utf8_lossy(&reply).into_owned())
    }

    /// The next cursor, and some keys.
    pub fn scan(&mut self, cursor: &str) -> Result<(String, Vec<Vec<u8>>)> {
        let strange = || err!(Incompatible, "the server answers strangely to SCAN");
        let Reply::List(both) = self.call(&["SCAN", cursor, "COUNT", "1000"])? else {
            return Err(strange());
        };
        let mut both = both.into_iter();
        let next = both.next().and_then(Reply::bytes).ok_or_else(strange)?;
        let Some(Reply::List(keys)) = both.next() else {
            return Err(strange());
        };
        let next = String::from_utf8_lossy(&next).into_owned();
        Ok((next, keys.into_iter().filter_map(Reply::bytes).collect()))
    }

    pub fn reply(&mut self) -> Result<Reply> {
        let head = line(&mut self.stream).map_err(lost)?;
        let strange = || err!(Connection, "this is no server of Redis or Valkey");
        let (kind, rest) = head.split_at_checked(1).ok_or_else(strange)?;
        let number = || rest.parse::<i64>().map_err(|_| strange());
        Ok(match kind {
            "+" => Reply::Bytes(rest.into()),
            "-" => return Err(refused(rest)),
            ":" => Reply::Number(number()?),
            "$" => match number()? {
                ..=-1 => Reply::Nothing,
                len => {
                    // Not all at once, in case that the number is wrong.
                    let mut bytes = Vec::new();
                    let len = len as u64;
                    let read = self.stream.by_ref().take(len).read_to_end(&mut bytes);
                    if read.map_err(lost)? as u64 != len {
                        return Err(lost(std::io::ErrorKind::UnexpectedEof.into()));
                    }
                    self.stream.read_exact(&mut [0; 2]).map_err(lost)?;
                    Reply::Bytes(bytes)
                }
            },
            "*" => match number()? {
                ..=-1 => Reply::Nothing,
                len => Reply::List((0..len).map(|_| self.reply()).collect::<Result<_>>()?),
            },
            _ => return Err(strange()),
        })
    }

    /// The answer to `SYNC`.
    pub fn snapshot(&mut self, out: &mut dyn Write) -> Result<()> {
        // Empty lines only tell that it is still working.
        let head = loop {
            let line = line(&mut self.stream).map_err(lost)?;
            if !line.is_empty() {
                break line;
            }
        };
        if let Some(error) = head.strip_prefix('-') {
            return Err(refused(error));
        }
        let strange = || err!(Incompatible, "the server answers {head:?} to SYNC");
        let how = head.strip_prefix('$').ok_or_else(strange)?;
        if let Some(mark) = how.strip_prefix("EOF:") {
            return self.until(mark.as_bytes(), out);
        }
        let mut left: u64 = how.parse().map_err(|_| strange())?;
        while left > 0 {
            let data = self.stream.fill_buf().map_err(lost)?;
            let n = data.len().min(left.try_into().unwrap_or(usize::MAX));
            if n == 0 {
                return Err(lost(std::io::ErrorKind::UnexpectedEof.into()));
            }
            out.write_all(&data[..n])?;
            self.stream.consume(n);
            left -= n as u64;
        }
        Ok(())
    }

    /// Copies everything before `mark`, which comes last: the server waits then.
    fn until(&mut self, mark: &[u8], out: &mut dyn Write) -> Result<()> {
        let mut held = Vec::new();
        loop {
            let data = self.stream.fill_buf().map_err(lost)?;
            if data.is_empty() {
                return Err(lost(std::io::ErrorKind::UnexpectedEof.into()));
            }
            let n = data.len();
            held.extend_from_slice(data);
            self.stream.consume(n);
            let safe = held.len().saturating_sub(mark.len());
            if held[safe..] == *mark {
                out.write_all(&held[..safe])?;
                return Ok(());
            }
            out.write_all(&held[..safe])?;
            held.drain(..safe);
        }
    }
}

/// `NOAUTH Authentication required.`
fn refused(text: &str) -> Error {
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    let kind = if has(&["NOAUTH", "WRONGPASS", "invalid password", "AUTH"]) {
        ErrorKind::Authentication
    } else if has(&["NOPERM"]) {
        ErrorKind::PermissionDenied
    } else if has(&["payload version", "unknown command", "Bad data format"]) {
        ErrorKind::Incompatible
    } else if has(&["BUSYKEY", "OOM", "READONLY"]) {
        ErrorKind::Conflict
    } else if has(&["out of range"]) {
        ErrorKind::NotFound
    } else {
        ErrorKind::Other
    };
    err!(Other, "the server says: {text}").of(kind)
}
