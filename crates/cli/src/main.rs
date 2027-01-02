//! The `drain` command.

mod help;
mod ui;
mod update;

use drain::{Cancel, Error, ErrorKind, Events, NAMES, Settings, ValueKind};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

type Result<T> = std::result::Result<T, Failure>;

/// What is shown when nothing can be done.
struct Failure {
    kind: ErrorKind,
    message: String,
    hint: Option<String>,
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self {
            kind: e.kind(),
            message: e.to_string(),
            hint: e.hint().map(str::to_string),
        }
    }
}

/// All errors of the command itself are about how it was called.
fn usage(message: impl Into<String>, hint: &str) -> Failure {
    Failure {
        kind: ErrorKind::Usage,
        message: message.into(),
        hint: (!hint.is_empty()).then(|| hint.to_string()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let json = args.iter().any(|a| a == "--json");
    match run(&args, json) {
        Ok(code) => code,
        Err(e) => {
            ui::print_error(&e, json);
            ExitCode::from(match e.kind {
                ErrorKind::Usage => 2,
                ErrorKind::Cancelled if STOP.get().is_some_and(Cancel::is_cancelled) => 130,
                _ => 1,
            })
        }
    }
}

const COMMANDS: &[&str] = &[
    "check", "backup", "list", "restore", "verify", "prune", "dump", "export", "init", "diff",
    "generate", "schema", "migrate", "finish", "rollback", "rehearse", "tools", "keygen", "update",
    "guide",
];

/// What follows `drain schema`.
const OF_SCHEMA: &[&str] = &["derive-steps"];

/// Two things were compared, and they are not the same.
const DIFFERENT: u8 = 3;

fn run(args: &[String], json: bool) -> Result<ExitCode> {
    let Some(command) = args.first() else {
        eprint!("{}", help::SHORT);
        return Ok(ExitCode::from(2));
    };
    let asks = |names: &[&str]| args.iter().any(|a| names.contains(&a.as_str()));
    match command.as_str() {
        "--version" | "-V" => {
            ui::print_line(concat!("drain ", env!("CARGO_PKG_VERSION")));
            return Ok(ExitCode::SUCCESS);
        }
        "help" | "--help" | "-h" => {
            ui::print_line(help::LONG.trim_end());
            return Ok(ExitCode::SUCCESS);
        }
        name if COMMANDS.contains(&name) => {}
        name => {
            let hint = match nearest(name, COMMANDS.iter().copied()) {
                Some(near) => format!("did you mean drain {near}?"),
                None => "drain --help lists all commands".into(),
            };
            return Err(usage(format!("there is no command {name}"), &hint));
        }
    }
    if asks(&["--help", "-h"]) {
        ui::print_line(help::LONG.trim_end());
        return Ok(ExitCode::SUCCESS);
    }
    let Input {
        mut settings,
        places,
        output,
    } = read(command, &args[1..], json)?;
    let ui = Arc::new(ui::Ui::new(output));
    settings.events = Events::new({
        let ui = ui.clone();
        move |event| ui.event(event)
    });
    settings.cancel = stop_signal();
    let places: Vec<&str> = places.iter().map(String::as_str).collect();
    let result = perform(command, settings, &places, &ui);
    ui.finish();
    result
}

struct Input {
    settings: Settings,
    /// Everything that is no option.
    places: Vec<String>,
    output: ui::Output,
}

fn read(command: &str, args: &[String], json: bool) -> Result<Input> {
    let mut input = Input {
        settings: Settings::default(),
        places: Vec::new(),
        output: ui::Output {
            json,
            ..Default::default()
        },
    };
    let mut given: Vec<(&str, String)> = Vec::new();
    let mut files = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let Some(flag) = arg.strip_prefix("--") else {
            match arg.as_str() {
                "-q" => input.output.quiet = true,
                "-v" => input.output.verbose = true,
                "-P" => input.output.progress = true,
                "-n" => given.push(("dry-run", "true".into())),
                _ if arg.len() > 1 && arg.starts_with('-') => return Err(unknown(arg)),
                _ => input.places.push(arg.clone()),
            }
            continue;
        };
        if flag.is_empty() {
            input.places.extend(args.by_ref().cloned());
            break;
        }
        let (name, inline) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (flag, None),
        };
        match name {
            "quiet" => input.output.quiet = true,
            "verbose" => input.output.verbose = true,
            "progress" => input.output.progress = true,
            "json" => {}
            _ => {
                let known = NAMES.iter().find(|(n, _)| *n == name);
                let kind = match known {
                    Some((_, kind)) => *kind,
                    None if name == "config" => ValueKind::Many,
                    None => return Err(unknown(arg)),
                };
                let value = match (inline, kind) {
                    (Some(value), _) => value,
                    (None, ValueKind::Switch) => "true".into(),
                    (None, _) => match args.next() {
                        Some(value) => value.clone(),
                        None => return Err(usage(format!("--{name} needs a value"), "")),
                    },
                };
                match known {
                    Some((name, _)) => given.push((name, value)),
                    None => files.push(value),
                }
            }
        }
    }
    // Options are stronger than files, wherever they are.
    for file in files {
        let text = std::fs::read_to_string(&file)
            .map_err(|e| usage(format!("cannot read --config {file}: {e}"), ""))?;
        // Only some commands need the database, whose password may be elsewhere.
        let needed = |line: &&str| {
            matches!(
                command,
                "check"
                    | "backup"
                    | "dump"
                    | "init"
                    | "diff"
                    | "generate"
                    | "migrate"
                    | "finish"
                    | "rollback"
            ) || line.split_whitespace().next() != Some("from")
        };
        // Lines stay where they are, for messages.
        let lines = text
            .lines()
            .map(|l| Some(l).filter(needed).unwrap_or_default());
        let text = lines.collect::<Vec<_>>().join("\n");
        input.settings.read(&text).map_err(|e| Failure {
            message: format!("{file}: {e}"),
            ..Failure::from(e)
        })?;
    }
    let mut replaced = Vec::new();
    for (name, value) in given {
        if !replaced.contains(&name) {
            input.settings.clear(name);
            replaced.push(name);
        }
        input.settings.set(name, &value).map_err(|e| Failure {
            message: format!("--{e}"),
            ..Failure::from(e)
        })?;
    }
    Ok(input)
}

fn unknown(arg: &str) -> Failure {
    let name = arg
        .trim_start_matches('-')
        .split('=')
        .next()
        .unwrap_or_default();
    let names = NAMES.iter().map(|(name, _)| *name);
    let hint = match nearest(
        name,
        names.chain(["config", "json", "quiet", "verbose", "progress"]),
    ) {
        Some(near) => format!("did you mean --{near}?"),
        None => "drain --help lists all options".into(),
    };
    usage(format!("there is no option {arg}"), &hint)
}

fn nearest<'a>(name: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let near = names.map(|n| (distance(name, n), n)).min()?;
    (near.0 <= 2 && near.0 < name.len()).then_some(near.1)
}

/// How many letters have to be changed.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = i;
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let cost = diagonal + usize::from(x != *y);
            diagonal = row[j + 1];
            row[j + 1] = cost.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

fn perform(command: &str, mut s: Settings, places: &[&str], ui: &ui::Ui) -> Result<ExitCode> {
    let to_all = |s: &mut Settings, places: &[&str]| -> Result<()> {
        if !places.is_empty() {
            s.clear("to");
        }
        for place in places {
            s.set("to", place)?;
        }
        Ok(())
    };
    let too_many = |most: usize, form: &str| match places.get(most) {
        Some(extra) => Err(usage(format!("{extra} is one too many"), form)),
        None => Ok(()),
    };
    match command {
        "backup" | "check" => {
            if let Some((from, to)) = places.split_first() {
                s.set("from", from)?;
                to_all(&mut s, to)?;
            }
            if command == "check" {
                ui.check(&drain::check(&s)?);
                return Ok(ExitCode::SUCCESS);
            }
            let backup = drain::backup(&s)?;
            ui.backup(&backup);
            return Ok(ExitCode::from(if backup.is_partial() { 23 } else { 0 }));
        }
        "restore" => {
            too_many(2, "drain restore PLACE DATABASE")?;
            match places {
                [from, to] => {
                    s.set("from", from)?;
                    to_all(&mut s, &[to])?;
                }
                // From the place in the settings.
                [to] if !s.to.is_empty() => {
                    s.from = Some(s.to[0].clone());
                    to_all(&mut s, &[to])?;
                }
                _ => {
                    return Err(usage(
                        "restore needs a place and a database",
                        "drain restore PLACE DATABASE",
                    ));
                }
            }
            ui.restored(&drain::restore(&s)?);
        }
        "list" => {
            too_many(1, "drain list PLACE")?;
            to_all(&mut s, places)?;
            ui.list(&drain::list(&s)?);
        }
        "verify" => {
            too_many(1, "drain verify PLACE[#ID]")?;
            to_all(&mut s, places)?;
            ui.verified(&drain::verify(&s)?);
        }
        "prune" => {
            to_all(&mut s, places)?;
            let dry_run = s.dry_run;
            for pruned in drain::prune(&s)? {
                ui.pruned(&pruned, dry_run);
            }
        }
        "dump" => {
            too_many(2, "drain dump DATABASE [FILE]")?;
            if let Some(from) = places.first() {
                s.set("from", from)?;
            }
            match places.get(1) {
                Some(file) if *file != "-" => ui.dumped(drain::dump(&s, file)?),
                _ => {
                    if ui.json() {
                        return Err(usage(
                            "--json and the dump cannot both go to stdout",
                            "drain dump DATABASE FILE",
                        ));
                    }
                    ui.dumped(drain::dump_to(&s, std::io::stdout())?);
                }
            }
        }
        "export" => {
            too_many(1, "drain export ARCHIVE [--out FILE]")?;
            if let Some(from) = places.first() {
                s.set("from", from)?;
            }
            match s.out.clone() {
                Some(file) if file.as_os_str() != "-" => ui.exported(&drain::export(&s, file)?),
                _ if ui.json() => {
                    return Err(usage(
                        "--json and the SQL cannot both go to stdout",
                        "drain export ARCHIVE --out FILE",
                    ));
                }
                _ => {
                    drain::export_to(&s, std::io::stdout())?;
                }
            }
        }
        "init" => {
            too_many(2, "drain init DATABASE [FILE|DIRECTORY]")?;
            if let Some(from) = places.first() {
                s.set("from", from)?;
            }
            if let Some(file) = places.get(1) {
                s.set("out", file)?;
            }
            ui.initialized(&drain::init(&s)?);
        }
        "diff" => {
            too_many(2, "drain diff A B")?;
            match places {
                [from, to] => {
                    s.set("from", from)?;
                    to_all(&mut s, &[to])?;
                }
                _ => {
                    return Err(usage(
                        "diff needs two things to compare: databases, or schemas such as schema.drn",
                        "drain diff A B",
                    ));
                }
            }
            let diff = drain::diff(&s)?;
            ui.compared(&diff);
            return Ok(ExitCode::from(if diff.is_same() { 0 } else { DIFFERENT }));
        }
        "generate" => {
            too_many(1, "drain generate SOURCE --orm NAME --out FILE")?;
            if let Some(from) = places.first() {
                s.set("from", from)?;
            }
            let check = s.check;
            let generated = drain::generate(&s)?;
            ui.generated(&generated, check);
            let late = check && generated.changed;
            return Ok(ExitCode::from(if late { DIFFERENT } else { 0 }));
        }
        "schema" => {
            let form = "drain schema derive-steps [--schema FILE|DIRECTORY]";
            match places.first() {
                Some(name) if OF_SCHEMA.contains(name) => {}
                Some(name) => {
                    let hint = match nearest(name, OF_SCHEMA.iter().copied()) {
                        Some(near) => format!("did you mean drain schema {near}?"),
                        None => form.into(),
                    };
                    return Err(usage(format!("there is no command schema {name}"), &hint));
                }
                None => return Err(usage("schema needs to know what to do", form)),
            }
            if let Some(path) = places.get(1) {
                s.set("schema", path)?;
            }
            too_many(2, form)?;
            let (check, dry_run) = (s.check, s.dry_run);
            let derived = drain::derive_steps(&s)?;
            ui.derived(&derived, check, dry_run);
            let late = check && !derived.is_done();
            return Ok(ExitCode::from(if late { DIFFERENT } else { 0 }));
        }
        "migrate" | "finish" | "rollback" => {
            if let Some((from, to)) = places.split_first() {
                s.set("from", from)?;
                to_all(&mut s, to)?;
            }
            let dry_run = s.dry_run;
            let done = match command {
                "migrate" => drain::migrate(&s)?,
                "finish" => drain::finish(&s)?,
                _ => drain::rollback(&s)?,
            };
            ui.migrated(command, &done, dry_run);
        }
        "rehearse" => {
            let form = "drain rehearse ARCHIVE TEST-DATABASE";
            too_many(2, form)?;
            let [from, to] = places else {
                return Err(usage(
                    "rehearse needs an archive, and a test database to restore it into",
                    form,
                ));
            };
            s.set("from", from)?;
            to_all(&mut s, &[to])?;
            let rehearsed = drain::rehearse(&s)?;
            ui.rehearsed(&rehearsed);
            let same = rehearsed.is_same();
            return Ok(ExitCode::from(if same { 0 } else { DIFFERENT }));
        }
        "tools" => {
            ui.tools(&match places {
                [] => drain::tools(&s)?,
                names => drain::get_tools(&s, names)?,
            });
        }
        "keygen" => {
            too_many(1, "drain keygen [FILE]")?;
            keygen(places.first().copied(), ui)?;
        }
        "update" => {
            too_many(1, "drain update [X.Y.Z]")?;
            ui.updated(&update::update(
                places.first().copied(),
                s.dry_run,
                &s.cancel,
            )?);
        }
        _ => ui::print_line(help::GUIDE.trim_end()),
    }
    Ok(ExitCode::SUCCESS)
}

/// Prints a new pair of keys, or writes it into a file, in the form of `age-keygen`.
fn keygen(file: Option<&str>, ui: &ui::Ui) -> Result<()> {
    use std::io::Write;
    let pair = drain::keygen();
    let text = format!("# public key: {}\n{}\n", pair.public, pair.private_key());
    match file {
        None if ui.json() => ui.keys(&pair.public, Some(pair.private_key())),
        None => ui::print_line(text.trim_end()),
        Some(path) => {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let written = options
                .open(path)
                .and_then(|mut f| f.write_all(text.as_bytes()));
            written.map_err(|e| Failure {
                kind: ErrorKind::Other,
                message: format!("{path}: {e}"),
                hint: None,
            })?;
            ui.keys(&pair.public, None);
        }
    }
    Ok(())
}

static STOP: OnceLock<Cancel> = OnceLock::new();

/// Ctrl-C ends the job properly, a second one at once.
fn stop_signal() -> Cancel {
    let cancel = STOP.get_or_init(Cancel::new).clone();
    imp::install();
    cancel
}

/// Only atomics here: it may interrupt anything.
fn stop() -> bool {
    match STOP.get() {
        Some(cancel) if !cancel.is_cancelled() => {
            cancel.cancel();
            true
        }
        _ => false,
    }
}

#[cfg(unix)]
mod imp {
    use std::ffi::c_int;

    unsafe extern "C" {
        fn signal(signal: c_int, handler: extern "C" fn(c_int)) -> usize;
        fn _exit(code: c_int) -> !;
    }

    extern "C" fn handler(_: c_int) {
        if !super::stop() {
            // SAFETY: allowed in signal handlers.
            unsafe { _exit(130) }
        }
    }

    pub fn install() {
        const SIGINT: c_int = 2;
        const SIGTERM: c_int = 15;
        // SAFETY: the handler only does what handlers may do.
        unsafe {
            signal(SIGINT, handler);
            signal(SIGTERM, handler);
        }
    }
}

#[cfg(windows)]
mod imp {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
    }

    extern "system" fn handler(_: u32) -> i32 {
        // Otherwise the next handler ends the process.
        i32::from(super::stop())
    }

    pub fn install() {
        // SAFETY: the handler is a function that stays.
        unsafe { SetConsoleCtrlHandler(handler, 1) };
    }
}
