//! Puts keys into a server.

use super::client::{Client, line};
use crate::ErrorKind;
use crate::error::{Error, Result, bail, err};
use crate::event::Ctx;
use crate::sys;
use crate::tools::Version;
use std::io::{BufRead, Read};

/// Commands that may wait for their answers, and the bytes of them.
const COMMANDS: usize = 1000;
const BYTES: usize = 1 << 20;

pub struct Loader<'a> {
    client: &'a mut Client,
    /// Where the keys go, if not where they came from.
    target: Option<u32>,
    /// The database that they come from.
    from: Option<u32>,
    /// `RESTORE` takes a point in time, not only how long.
    absolute: bool,
    open: usize,
    ctx: &'a Ctx,
}

impl<'a> Loader<'a> {
    pub fn new(
        client: &'a mut Client,
        target: Option<u32>,
        version: &Version,
        ctx: &'a Ctx,
    ) -> Self {
        Self {
            client,
            target,
            from: None,
            absolute: version.major() >= 5,
            open: 0,
            ctx,
        }
    }

    pub fn select(&mut self, db: u32) -> Result<()> {
        if self.from == Some(db) {
            return Ok(());
        }
        match (self.target, self.from) {
            (Some(target), Some(_)) => bail!(
                Usage,
                "the dump has several databases, which cannot all go into {target}: leave the number out of the URL"
            ),
            (Some(_), None) => {}
            (None, _) => self.queue(&[b"SELECT", db.to_string().as_bytes()])?,
        }
        self.from = Some(db);
        Ok(())
    }

    /// `expires` in milliseconds since 1970, or 0.
    pub fn key(&mut self, key: &[u8], expires: i64, payload: &[u8]) -> Result<()> {
        let left = expires - sys::now() * 1000;
        if expires > 0 && left <= 0 {
            return Ok(());
        }
        let time = if self.absolute || expires == 0 {
            expires
        } else {
            left
        };
        let time = time.to_string();
        let mut args = vec![&b"RESTORE"[..], key, time.as_bytes(), payload, b"REPLACE"];
        if self.absolute && expires > 0 {
            args.push(b"ABSTTL");
        }
        self.queue(&args)
    }

    pub fn functions(&mut self, payload: &[u8]) -> Result<()> {
        self.queue(&[b"FUNCTION", b"RESTORE", payload, b"REPLACE"])
    }

    fn queue(&mut self, args: &[&[u8]]) -> Result<()> {
        self.client.queue(args)?;
        self.open += 1;
        match self.open >= COMMANDS || self.client.waiting() >= BYTES {
            true => self.finish(),
            false => Ok(()),
        }
    }

    /// Sends what waits, and reads all answers.
    pub fn finish(&mut self) -> Result<()> {
        self.ctx.check()?;
        self.client.flush()?;
        for _ in 0..std::mem::take(&mut self.open) {
            self.client.reply().map_err(|e| match e.kind() {
                ErrorKind::Incompatible => e.with_hint(
                    "a server only takes keys of the same or an older version, and Valkey 9 none of Redis 7.4 or newer",
                ),
                _ => e,
            })?;
        }
        Ok(())
    }
}

/// Reads a file of commands, as drain writes it.
pub fn commands(input: &mut dyn BufRead, loader: &mut Loader) -> Result<()> {
    while !input.fill_buf().map_err(crate::codec::broken)?.is_empty() {
        let command = command(input)?;
        let args: Vec<&[u8]> = command.iter().map(Vec::as_slice).collect();
        let number = |arg: &[u8]| {
            let text = std::str::from_utf8(arg).ok();
            text.and_then(|t| t.parse::<i64>().ok()).ok_or_else(strange)
        };
        match args[..] {
            [b"SELECT", db] => loader.select(number(db)?.try_into().map_err(|_| strange())?)?,
            [b"RESTORE", key, at, payload, b"ABSTTL"] => loader.key(key, number(at)?, payload)?,
            _ => return Err(strange()),
        }
    }
    Ok(())
}

fn strange() -> Error {
    err!(Corrupt, "the file has other commands than those of drain")
        .with_hint("redis-cli --pipe takes any commands")
}

fn command(input: &mut dyn BufRead) -> Result<Vec<Vec<u8>>> {
    let number = |input: &mut dyn BufRead, mark: char, most: u64| {
        let line = line(input).map_err(crate::codec::broken)?;
        let n = line.strip_prefix(mark).and_then(|n| n.parse::<u64>().ok());
        n.filter(|n| *n <= most).ok_or_else(strange)
    };
    let count = number(input, '*', 8)?;
    let mut args = Vec::new();
    for _ in 0..count {
        let len = number(input, '$', 1 << 32)?;
        let mut arg = Vec::new();
        let read = (&mut *input).take(len + 2).read_to_end(&mut arg);
        read.map_err(crate::codec::broken)?;
        if !arg.ends_with(b"\r\n") || arg.len() as u64 != len + 2 {
            bail!(Corrupt, "the file ends too early");
        }
        arg.truncate(arg.len() - 2);
        args.push(arg);
    }
    Ok(args)
}
