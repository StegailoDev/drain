//! Runs programs, here or in a container: passwords through the environment, data
//! through pipes, and an end when the job has to stop.

use super::{Home, Toolbox, program};
use crate::ErrorKind;
use crate::error::{Error, Result, err};
use crate::event::Ctx;
use crate::sys;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// A program with its arguments.
pub struct Cmd<'a> {
    toolbox: &'a Toolbox,
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    /// Must not be shown.
    secrets: Vec<String>,
    /// Files and directories that the program needs, and where it finds them.
    mounts: Vec<(PathBuf, String)>,
    ctx: &'a Ctx,
}

impl<'a> Cmd<'a> {
    pub fn new(toolbox: &'a Toolbox, program: &str, ctx: &'a Ctx) -> Self {
        Self {
            toolbox,
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            secrets: Vec::new(),
            mounts: Vec::new(),
            ctx,
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<S: Into<String>>(mut self, args: impl IntoIterator<Item = S>) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, name: &str, value: impl Into<String>) -> Self {
        self.env.push((name.into(), value.into()));
        self
    }

    /// Everybody on the computer can see arguments, but not this.
    pub fn secret(mut self, name: &str, value: &str) -> Self {
        self.secrets.push(value.into());
        self.env(name, value)
    }

    /// Something in a file, whose contents must not be shown.
    pub fn hide(mut self, value: &str) -> Self {
        self.secrets.push(value.into());
        self
    }

    /// Lets the program use a file or directory of this computer, and returns its path
    /// there. In a running container, it has to be a path in the container.
    pub fn file(&mut self, path: &str) -> String {
        if !matches!(self.toolbox.home, Home::Image(_)) {
            return path.into();
        }
        let path = std::path::absolute(path).unwrap_or_else(|_| path.into());
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let inside = format!("/drain/{}/{name}", self.mounts.len());
        self.mounts.push((path.clone(), inside.clone()));
        inside
    }

    /// The name of a host as the program has to call it.
    pub fn host(&self, host: &str) -> String {
        let local = matches!(host, "localhost" | "127.0.0.1" | "::1");
        // Containers share the network of the host only on Linux.
        match self.toolbox.home {
            Home::Image(_) if local && !cfg!(target_os = "linux") => "host.docker.internal".into(),
            _ => host.into(),
        }
    }

    /// Lets the program read a file that was written into the directory `from` of this
    /// computer, which [`file`](Self::file) has made known as `inside`.
    pub fn share(toolbox: &Toolbox, from: &Path, inside: &str, ctx: &Ctx) -> Result<()> {
        let Home::Container(name) = &toolbox.home else {
            return Ok(());
        };
        let to = format!("{name}:{inside}");
        docker(&["cp", "-q", &from.to_string_lossy(), &to], ctx)
    }

    /// Removes such a file there.
    pub fn unshare(toolbox: &Toolbox, inside: &str, ctx: &Ctx) {
        if let Home::Container(name) = &toolbox.home {
            let _ = docker(&["exec", "-u", "0", name, "rm", "-rf", inside], ctx);
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self.toolbox.home, Home::Directory(_))
    }

    fn spawn(&self, stdin: Stdio) -> Result<Running> {
        let mut name = None;
        let mut command = match &self.toolbox.home {
            Home::Directory(dir) => {
                let path = program(dir, &self.program).ok_or_else(|| {
                    err!(
                        ToolMissing,
                        "there is no {} in {}",
                        self.program,
                        dir.display()
                    )
                })?;
                Command::new(path)
            }
            home => {
                let mut c = Command::new("docker");
                match home {
                    Home::Image(_) => {
                        static COUNT: AtomicU32 = AtomicU32::new(0);
                        let id = COUNT.fetch_add(1, Relaxed);
                        let id = format!("drain-{}-{id}", std::process::id());
                        c.args(["run", "--rm", "-i", "--name", &id]);
                        if cfg!(target_os = "linux") {
                            c.args(["--network", "host"]);
                        }
                        // So that files it writes are ours, and it may read our keys.
                        #[cfg(unix)]
                        // SAFETY: these cannot fail.
                        c.arg("--user")
                            .arg(unsafe { format!("{}:{}", libc::getuid(), libc::getgid()) });
                        for (from, to) in &self.mounts {
                            c.arg("-v").arg(format!("{}:{to}", from.display()));
                        }
                        c.args(["--entrypoint", &self.program]);
                        name = Some(id);
                    }
                    _ => {
                        c.args(["exec", "-i"]);
                    }
                }
                // Without values, which Docker takes from its own environment.
                for (key, _) in &self.env {
                    c.args(["-e", key]);
                }
                match home {
                    Home::Image(image) => c.arg(image),
                    Home::Container(name) => c.args([name, &self.program]),
                    Home::Directory(_) => &mut c,
                };
                c
            }
        };
        command
            .args(&self.args)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            // Messages that drain understands.
            .env("LC_ALL", "C.UTF-8")
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        self.ctx.check()?;
        let child = command.spawn().map_err(|e| missing(&command, e))?;
        Running::new(child, name, self.ctx)
    }

    /// Runs it, and returns what it prints.
    pub fn output(&self) -> Result<String> {
        let mut out = Vec::new();
        self.write_to(&mut out)?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// Runs it, and passes on what it prints.
    pub fn write_to(&self, out: &mut dyn Write) -> Result<()> {
        let mut running = self.spawn(Stdio::null())?;
        let mut stdout = running.child().stdout.take();
        let copied = match &mut stdout {
            Some(stdout) => copy(stdout, out),
            None => Ok(()),
        };
        if copied.is_err() {
            running.kill();
        }
        self.finish(running, copied)
    }

    /// Runs it, lets it read `input`, and returns what it prints.
    pub fn answer(&self, input: &str) -> Result<String> {
        let mut running = self.spawn(Stdio::piped())?;
        let (stdin, stdout) = {
            let mut child = running.child();
            (child.stdin.take(), child.stdout.take())
        };
        let ctx = self.ctx.clone();
        let said = sys::thread("drain-out", move || {
            let mut said = Vec::new();
            match stdout {
                Some(mut stdout) => {
                    copy(&mut stdout, &mut Counting(&mut said, &ctx)).map(|()| said)
                }
                None => Ok(said),
            }
        })?;
        if let Some(mut stdin) = stdin {
            // If it does not read all of it, it says itself why.
            let _ = copy(&mut input.as_bytes(), &mut stdin);
        }
        let said = said
            .join()
            .unwrap_or_else(|_| Err(Failed::Read(err!(Other, "internal error"))));
        let (said, copied) = match said {
            Ok(said) => (said, Ok(())),
            Err(e) => {
                running.kill();
                (Vec::new(), Err(e))
            }
        };
        self.finish(running, copied)?;
        Ok(String::from_utf8_lossy(&said).into_owned())
    }

    /// Runs it, and lets it read `input`.
    pub fn read_from(&self, input: &mut dyn Read) -> Result<()> {
        let mut running = self.spawn(Stdio::piped())?;
        let (stdin, stdout) = {
            let mut child = running.child();
            (child.stdin.take(), child.stdout.take())
        };
        // What it says there is of no interest, but has to be read.
        let drained = sys::thread("drain-out", move || {
            if let Some(mut stdout) = stdout {
                let _ = std::io::copy(&mut stdout, &mut std::io::sink());
            }
        })?;
        let copied = match stdin {
            Some(mut stdin) => copy(input, &mut stdin),
            None => Ok(()),
        };
        // Without all of the input, it must not come to an orderly end. If it does not
        // read any more, its own reason is the better one.
        let copied = match copied {
            Err(Failed::Write(_)) => Ok(()),
            Err(e) => {
                running.kill();
                Err(e)
            }
            Ok(()) => Ok(()),
        };
        let result = self.finish(running, copied);
        let _ = drained.join();
        result
    }

    /// Runs it with `input`, and lets `next` read what it prints, after `before`.
    /// `next` only sees the end if all has gone well, so it can undo what it has done.
    pub fn pipe(&self, input: &mut dyn Read, next: &Cmd, before: String) -> Result<()> {
        let mut first = self.spawn(Stdio::piped())?;
        let mut second = next.spawn(Stdio::piped())?;
        let (stdin, stdout) = {
            let mut child = first.child();
            (child.stdin.take(), child.stdout.take())
        };
        let (next_in, next_out) = {
            let mut child = second.child();
            (child.stdin.take(), child.stdout.take())
        };
        let drained = sys::thread("drain-out", move || {
            if let Some(mut out) = next_out {
                let _ = std::io::copy(&mut out, &mut std::io::sink());
            }
        })?;
        let between = sys::thread("drain-pipe", move || {
            let (Some(stdout), Some(mut to)) = (stdout, next_in) else {
                return (None, false);
            };
            let passed = copy(&mut before.as_bytes().chain(stdout), &mut to);
            (Some(to), passed.is_ok())
        })?;
        let copied = match stdin {
            Some(mut stdin) => copy(input, &mut stdin),
            None => Ok(()),
        };
        let copied = match copied {
            // It says itself why it does not read any more.
            Err(Failed::Write(_)) => Ok(()),
            Err(e) => {
                second.kill();
                first.kill();
                Err(e)
            }
            Ok(()) => Ok(()),
        };
        let (to, passed) = between.join().unwrap_or((None, false));
        let result = self.finish(first, copied);
        if result.is_err() && passed {
            second.kill();
        }
        drop(to);
        let after = next.finish(second, Ok(()));
        let _ = drained.join();
        // If the second one has stopped by itself, that is the reason for the first.
        if passed {
            result.and(after)
        } else {
            after.and(result)
        }
    }

    /// Starts it for a conversation.
    pub fn talk(self) -> Result<Talk<'a>> {
        let mut running = self.spawn(Stdio::piped())?;
        let (stdin, stdout) = {
            let mut child = running.child();
            (child.stdin.take(), child.stdout.take())
        };
        let (Some(mut stdin), Some(stdout)) = (stdin, stdout) else {
            return Err(err!(Other, "internal error"));
        };
        // Somebody has to read the answers while it is still told more.
        let (say, said) = std::sync::mpsc::channel::<Vec<u8>>();
        sys::thread("drain-in", move || {
            for text in said {
                let sent = stdin.write_all(&text);
                if sent.and_then(|()| stdin.flush()).is_err() {
                    return;
                }
            }
        })?;
        Ok(Talk {
            cmd: self,
            running: Some(running),
            say: Some(say),
            answers: BufReader::with_capacity(256 << 10, stdout),
            marks: 0,
        })
    }

    fn finish(&self, running: Running, copied: std::result::Result<(), Failed>) -> Result<()> {
        let (status, said) = running.wait()?;
        self.ctx.check()?;
        if let Err(Failed::Read(e) | Failed::Write(e)) = copied {
            return Err(e);
        }
        let mut said = said;
        for secret in self.secrets.iter().filter(|s| s.len() > 2) {
            said = said.replace(secret.as_str(), "***");
        }
        if status.success() {
            for line in said.lines().filter(|l| !l.trim().is_empty()) {
                self.ctx.info(format!("{}: {line}", self.program));
            }
            return Ok(());
        }
        Err(explain(&self.program, &said, status))
    }
}

/// A `psql` that is told what to do step by step.
pub struct Talk<'a> {
    cmd: Cmd<'a>,
    /// `None` if it has ended.
    running: Option<Running>,
    say: Option<std::sync::mpsc::Sender<Vec<u8>>>,
    pub answers: BufReader<std::process::ChildStdout>,
    marks: u32,
}

impl Talk<'_> {
    /// Tells it something without waiting for the answer.
    pub fn say(&self, text: impl Into<Vec<u8>>) {
        if let Some(say) = &self.say {
            // If it has ended, the next answer tells why.
            let _ = say.send(text.into());
        }
    }

    /// What it prints for `text`.
    pub fn ask(&mut self, text: impl Into<Vec<u8>>) -> Result<String> {
        self.marks += 1;
        let mark = format!("drain-{}-{}", std::process::id(), self.marks);
        self.say(text);
        self.say(format!("\n\\echo {mark}\n"));
        let mut all = Vec::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            self.cmd.ctx.check()?;
            match self.answers.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return Err(self.why()),
                Ok(_) if line.trim_ascii_end() == mark.as_bytes() => break,
                Ok(_) => all.extend_from_slice(&line),
            }
        }
        Ok(String::from_utf8_lossy(&all).trim_end().replace('\r', ""))
    }

    /// Why it has ended before it should.
    pub fn why(&mut self) -> Error {
        self.say = None;
        let Some(running) = self.running.take() else {
            return err!(Other, "{} has ended", self.cmd.program);
        };
        match self.cmd.finish(running, Ok(())) {
            Err(e) => e,
            Ok(()) => err!(ToolFailed, "{} has ended too early", self.cmd.program),
        }
    }

    /// Waits for its orderly end.
    pub fn end(mut self) -> Result<()> {
        self.say = None;
        let _ = std::io::copy(&mut self.answers, &mut std::io::sink());
        match self.running.take() {
            Some(running) => self.cmd.finish(running, Ok(())),
            None => Ok(()),
        }
    }
}

impl Drop for Talk<'_> {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            running.kill();
            running.done.store(true, Relaxed);
            let _ = lock(&running.child).wait();
        }
    }
}

fn missing(command: &Command, e: std::io::Error) -> Error {
    let name = Path::new(command.get_program()).display();
    match e.kind() {
        std::io::ErrorKind::NotFound => err!(ToolMissing, "there is no {name}"),
        _ => Error::from(e).context(name),
    }
}

/// Runs something that is no program of a database.
pub fn run(command: &mut Command, ctx: &Ctx) -> Result<()> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let child = command.spawn().map_err(|e| missing(command, e))?;
    match Running::new(child, None, ctx)?.wait()? {
        (status, _) if status.success() => Ok(()),
        (status, said) => {
            ctx.check()?;
            let name = command.get_program().to_string_lossy();
            Err(explain(&name, &said, status))
        }
    }
}

/// Runs a command of Docker itself.
pub fn docker(args: &[&str], ctx: &Ctx) -> Result<()> {
    run(Command::new("docker").args(args), ctx)
}

/// Which side of a copy has failed.
enum Failed {
    Read(Error),
    Write(Error),
}

fn copy(from: &mut dyn Read, to: &mut dyn Write) -> std::result::Result<(), Failed> {
    let mut buf = vec![0; 256 << 10];
    loop {
        match from.read(&mut buf) {
            Ok(0) => return to.flush().map_err(|e| Failed::Write(e.into())),
            Ok(n) => to
                .write_all(&buf[..n])
                .map_err(|e| Failed::Write(e.into()))?,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(Failed::Read(crate::codec::broken(e))),
        }
    }
}

/// Tells about the progress.
struct Counting<'a>(&'a mut Vec<u8>, &'a Ctx);

impl Write for Counting<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(data);
        self.1.advance(data.len()).map_err(Error::into_io)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// How many lines of its messages are kept.
const LINES: usize = 40;

/// A process that ends together with the job.
struct Running {
    child: Arc<Mutex<Child>>,
    container: Option<String>,
    done: Arc<AtomicBool>,
    errors: std::thread::JoinHandle<String>,
}

fn lock(child: &Mutex<Child>) -> MutexGuard<'_, Child> {
    child.lock().unwrap_or_else(PoisonError::into_inner)
}

fn kill(child: &Mutex<Child>, container: Option<&str>) {
    let _ = lock(child).kill();
    if let Some(name) = container {
        let mut remove = Command::new("docker");
        remove.args(["rm", "-f", name]).stdin(Stdio::null());
        let _ = remove.stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

impl Running {
    fn new(mut child: Child, container: Option<String>, ctx: &Ctx) -> Result<Self> {
        let stderr = child.stderr.take();
        let errors = sys::thread("drain-err", move || {
            let mut kept = std::collections::VecDeque::new();
            let mut reader = stderr.map(BufReader::new);
            let mut line = Vec::new();
            while let Some(reader) = &mut reader
                && reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0)
            {
                if kept.len() == LINES {
                    kept.pop_front();
                }
                kept.push_back(String::from_utf8_lossy(&line).into_owned());
                line.clear();
            }
            kept.into_iter().collect()
        })?;
        let running = Self {
            child: Arc::new(Mutex::new(child)),
            container,
            done: Arc::default(),
            errors,
        };
        let (child, done) = (running.child.clone(), running.done.clone());
        let (container, ctx) = (running.container.clone(), ctx.clone());
        sys::thread("drain-stop", move || {
            while !done.load(Relaxed) {
                if ctx.check().is_err() {
                    return kill(&child, container.as_deref());
                }
                std::thread::park_timeout(Duration::from_millis(100));
            }
        })?;
        Ok(running)
    }

    fn child(&mut self) -> MutexGuard<'_, Child> {
        lock(&self.child)
    }

    fn kill(&self) {
        kill(&self.child, self.container.as_deref());
    }

    /// Its status, and its last messages.
    fn wait(self) -> Result<(ExitStatus, String)> {
        // It is at its end if it has closed this.
        let said = self.errors.join().unwrap_or_default();
        let mut pause = Duration::from_millis(1);
        let status = loop {
            // Not `wait`, during which nobody could kill it.
            let status = lock(&self.child).try_wait()?;
            if let Some(status) = status {
                break status;
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(50));
        };
        self.done.store(true, Relaxed);
        Ok((status, said))
    }
}

/// Makes an error of what a program has said.
fn explain(program: &str, said: &str, status: ExitStatus) -> Error {
    let lines: Vec<&str> = said
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let bad = |l: &&&str| {
        let l = l.to_ascii_lowercase();
        ["error", "fatal", "failed", "denied"]
            .iter()
            .any(|w| l.contains(w))
    };
    // The first complaint is the reason for the others.
    let first = lines.iter().position(|l| bad(&l));
    let shown = match first {
        Some(at) => &lines[at..lines.len().min(at + 3)],
        None => &lines[lines.len().saturating_sub(3)..],
    };
    let mut text = shown.join(" | ");
    if let Some((at, _)) = text.char_indices().nth(600) {
        text.truncate(at);
        text.push('…');
    }
    if text.is_empty() {
        text = format!("ended with {status}");
    }
    let text = text.strip_prefix(&format!("{program}: ")).unwrap_or(&text);
    err!(ToolFailed, "{program}: {text}").of(classify(text))
}

fn classify(text: &str) -> ErrorKind {
    let text = text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&[
        "authentication failed",
        "access denied for user",
        "no password supplied",
        "authenticationfailed",
        "unable to authenticate",
        "no pg_hba.conf entry",
    ]) {
        ErrorKind::Authentication
    } else if has(&[
        "could not connect",
        "connection refused",
        "could not translate host",
        "can't connect to",
        "unknown mysql server host",
        "unknown server host",
        "connection timed out",
        "timeout expired",
        "server selection error",
        "ssl connection error",
        "tls/ssl error",
        "certificate verify failed",
        "server certificate",
        "no such host",
        "connection to server",
        "lost connection",
        "could not receive data",
    ]) && !has(&["does not exist"])
    {
        ErrorKind::Connection
    } else if has(&["does not exist", "unknown database"]) {
        ErrorKind::NotFound
    } else if has(&[
        "permission denied",
        "must be superuser",
        "not authorized",
        "command denied",
    ]) {
        ErrorKind::PermissionDenied
    } else if has(&[
        "server version mismatch",
        "unsupported version",
        "unknown collation",
        "wire version",
    ]) {
        ErrorKind::Incompatible
    } else if has(&["no space left"]) {
        ErrorKind::DiskFull
    } else {
        ErrorKind::ToolFailed
    }
}

/// Whether a program is in the `PATH`.
#[cfg(feature = "fetch")]
pub fn exists(name: &str) -> Result<()> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    match std::env::split_paths(&path).any(|dir| program(&dir, name).is_some()) {
        true => Ok(()),
        false => Err(err!(ToolMissing, "there is no {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains() {
        let status = ExitStatus::default();
        let e = explain(
            "pg_dump",
            "pg_dump: error: connection to server at \"h\", port 1 failed: FATAL:  password authentication failed for user \"x\"\n",
            status,
        );
        assert_eq!(e.kind(), ErrorKind::Authentication);
        assert!(e.to_string().starts_with("pg_dump: error: connection"));
        for (text, kind) in [
            ("FATAL:  database \"x\" does not exist", ErrorKind::NotFound),
            (
                "mysqldump: Got error: 1049: Unknown database 'x'",
                ErrorKind::NotFound,
            ),
            ("error: server version mismatch", ErrorKind::Incompatible),
            ("x\ny\nERROR: syntax error\nmore", ErrorKind::ToolFailed),
            ("", ErrorKind::ToolFailed),
        ] {
            assert_eq!(explain("t", text, status).kind(), kind, "{text}");
        }
    }
}
