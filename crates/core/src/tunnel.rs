//! Reaches a database through another computer, with the `ssh` of this one.

use crate::error::{Error, Result, bail, err};
use crate::event::Ctx;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A port of this computer that leads to the database, until this is dropped.
pub struct Tunnel {
    ssh: Child,
    pub port: u16,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.ssh.kill();
        let _ = self.ssh.wait();
    }
}

impl Tunnel {
    /// `through` is `[USER@]HOST` or a name in the configuration of SSH.
    pub fn open(through: &str, host: &str, port: u16, ctx: &Ctx) -> Result<Self> {
        if through.starts_with('-') || through.is_empty() {
            bail!(Usage, "ssh: {through:?} is no USER@HOST");
        }
        // Free now, and most likely still so in a moment.
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        let host = match host.contains(':') {
            true => format!("[{host}]"),
            false => host.into(),
        };
        let ssh = Command::new("ssh")
            .args([
                "-N",
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ExitOnForwardFailure=yes",
            ])
            .args(["-o", "ServerAliveInterval=30", "-L"])
            .arg(format!("127.0.0.1:{free}:{host}:{port}"))
            .args(["--", through])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Error::from(e).context("cannot run ssh"))?;
        let mut tunnel = Self { ssh, port: free };
        let start = Instant::now();
        let to = SocketAddr::from((Ipv4Addr::LOCALHOST, free));
        loop {
            ctx.check()?;
            if tunnel.ssh.try_wait()?.is_some() {
                let mut said = String::new();
                if let Some(stderr) = &mut tunnel.ssh.stderr {
                    let _ = stderr.read_to_string(&mut said);
                }
                bail!(Connection, "ssh {through}: {}", said.trim());
            }
            if TcpStream::connect_timeout(&to, Duration::from_millis(500)).is_ok() {
                return Ok(tunnel);
            }
            if start.elapsed() > Duration::from_secs(30) {
                return Err(err!(Connection, "ssh {through} does not answer"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
