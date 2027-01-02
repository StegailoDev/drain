//! C API of drain. `include/drain.h` is the documentation and must be kept in step
//! with this file; `examples/backup.c` is compiled against it before a release.

#![allow(clippy::missing_safety_doc)]

use drain::{Cancel, Error, ErrorKind, Event, Events, Settings};
use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

const DRAIN_OK: c_int = 0;
const DRAIN_ERROR: c_int = 1;
const DRAIN_PARTIAL: c_int = 23;

const DRAIN_EVENT_WARNING: c_int = 0;
const DRAIN_EVENT_INFO: c_int = 1;

type EventFn = unsafe extern "C" fn(*mut c_void, c_int, *const c_char);
type ProgressFn = unsafe extern "C" fn(*mut c_void, u64, f64);

/// A callback and its argument.
#[derive(Clone, Copy)]
struct Callback<F>(F, *mut c_void);

// SAFETY: the header requires callbacks and their `user` pointer to be usable from
// any thread.
unsafe impl<F: Send> Send for Callback<F> {}
unsafe impl<F: Sync> Sync for Callback<F> {}

/// All but `cancel` belongs to one thread at a time. That one is used through a
/// pointer of its own, so that no reference to the rest is made for it.
pub struct Drain {
    settings: Settings,
    on_event: Option<Callback<EventFn>>,
    on_progress: Option<Callback<ProgressFn>>,
    result: CString,
    cancel: Cancel,
}

/// What the functions about the last error return.
#[derive(Default)]
struct LastError {
    message: CString,
    code: CString,
    hint: Option<CString>,
}

thread_local! {
    static LAST_ERROR: RefCell<LastError> = RefCell::default();
}

struct Failure {
    message: String,
    kind: ErrorKind,
    hint: Option<String>,
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self {
            message: e.to_string(),
            kind: e.kind(),
            hint: e.hint().map(str::to_string),
        }
    }
}

/// How the functions here are called is all that is checked here.
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            message,
            kind: ErrorKind::Usage,
            hint: None,
        }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

fn c_string(s: &str) -> CString {
    CString::new(s)
        .unwrap_or_else(|_| CString::new(s.replace('\0', "\u{fffd}")).unwrap_or_default())
}

/// Runs `f`, turning errors and panics into `DRAIN_ERROR`.
fn guard(f: impl FnOnce() -> Result<c_int, Failure>) -> c_int {
    let result = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        Err(Failure {
            kind: ErrorKind::Other,
            ..Failure::from("internal error")
        })
    });
    result.unwrap_or_else(|e| {
        let e = LastError {
            message: c_string(&e.message),
            code: c_string(e.kind.as_str()),
            hint: e.hint.as_deref().map(c_string),
        };
        LAST_ERROR.with(|last| *last.borrow_mut() = e);
        DRAIN_ERROR
    })
}

unsafe fn text<'a>(p: *const c_char, what: &str) -> Result<&'a str, String> {
    if p.is_null() {
        return Err(format!("{what} is NULL"));
    }
    // SAFETY: the header requires a NUL-terminated string.
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|_| format!("{what} is not valid UTF-8"))
}

#[unsafe(no_mangle)]
pub extern "C" fn drain_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn drain_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().message.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn drain_last_error_code() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().code.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn drain_last_error_hint() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().hint.as_ref().map_or(ptr::null(), |h| h.as_ptr()))
}

#[unsafe(no_mangle)]
pub extern "C" fn drain_new() -> *mut Drain {
    let cancel = Cancel::new();
    let mut settings = Settings::default();
    settings.cancel = cancel.clone();
    Box::into_raw(Box::new(Drain {
        settings,
        on_event: None,
        on_progress: None,
        result: CString::default(),
        cancel,
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn drain_free(job: *mut Drain) {
    if !job.is_null() {
        // SAFETY: made by `drain_new` and not freed before.
        drop(unsafe { Box::from_raw(job) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn drain_set(
    job: *mut Drain,
    name: *const c_char,
    value: *const c_char,
) -> c_int {
    guard(|| {
        // SAFETY: the header requires a live job and valid strings.
        let (settings, name, value) =
            unsafe { (settings(job)?, text(name, "name")?, text(value, "value")?) };
        settings.set(name, value)?;
        Ok(DRAIN_OK)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn drain_read(job: *mut Drain, config: *const c_char) -> c_int {
    guard(|| {
        // SAFETY: the header requires a live job and a valid string.
        let (settings, config) = unsafe { (settings(job)?, text(config, "text")?) };
        settings.read(config)?;
        Ok(DRAIN_OK)
    })
}

unsafe fn settings<'a>(job: *mut Drain) -> Result<&'a mut Settings, Failure> {
    if job.is_null() {
        return Err("job is NULL".into());
    }
    // SAFETY: the caller has a live job, which no other thread changes.
    Ok(unsafe { &mut (*job).settings })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn drain_on_event(
    job: *mut Drain,
    callback: Option<EventFn>,
    user: *mut c_void,
) {
    if !job.is_null() {
        // SAFETY: the header requires a live job.
        unsafe { (*job).on_event = callback.map(|f| Callback(f, user)) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn drain_on_progress(
    job: *mut Drain,
    callback: Option<ProgressFn>,
    user: *mut c_void,
) {
    if !job.is_null() {
        // SAFETY: the header requires a live job.
        unsafe { (*job).on_progress = callback.map(|f| Callback(f, user)) };
    }
}

fn events(
    on_event: Option<Callback<EventFn>>,
    on_progress: Option<Callback<ProgressFn>>,
) -> Events {
    Events::new(move |event| {
        // Capture the whole wrappers, which are `Send`, not their fields.
        let (on_event, on_progress) = (&on_event, &on_progress);
        let (kind, message) = match event {
            Event::Warning(s) => (DRAIN_EVENT_WARNING, s),
            Event::Info(s) => (DRAIN_EVENT_INFO, s),
            Event::Progress { bytes, elapsed } => {
                if let Some(Callback(f, user)) = on_progress {
                    // SAFETY: a valid function per the header.
                    unsafe { f(*user, bytes, elapsed.as_secs_f64()) };
                }
                return;
            }
            _ => return,
        };
        if let Some(Callback(f, user)) = on_event {
            let message = c_string(message);
            // SAFETY: a valid function per the header.
            unsafe { f(*user, kind, message.as_ptr()) };
        }
    })
}

/// The result as JSON, and whether some places have no backup.
fn perform(command: &str, s: &Settings) -> Result<(String, bool), Failure> {
    fn array<T>(all: &[T], json: impl Fn(&T) -> String) -> String {
        format!("[{}]", all.iter().map(json).collect::<Vec<_>>().join(","))
    }
    let json = match command {
        "backup" => {
            let backup = drain::backup(s)?;
            return Ok((backup.to_json(), backup.is_partial()));
        }
        "restore" => drain::restore(s)?.to_json(),
        "check" => drain::check(s)?.to_json(),
        "verify" => drain::verify(s)?.to_json(),
        "list" => array(&drain::list(s)?, |run| run.to_json()),
        "prune" => array(&drain::prune(s)?, |pruned| pruned.to_json()),
        "tools" => array(&drain::tools(s)?, |tool| tool.to_json()),
        "dump" => {
            let [file] = &s.to[..] else {
                return Err("dump needs one file as \"to\"".into());
            };
            format!("{{\"bytes\":{}}}", drain::dump(s, file.expose())?)
        }
        "export" => {
            let Some(file) = &s.out else {
                return Err("export needs a file as \"out\"".into());
            };
            drain::export(s, file)?.to_json()
        }
        "init" => drain::init(s)?.to_json(),
        "diff" => drain::diff(s)?.to_json(),
        "generate" => drain::generate(s)?.to_json(),
        "derive-steps" => drain::derive_steps(s)?.to_json(),
        "migrate" => drain::migrate(s)?.to_json(),
        "finish" => drain::finish(s)?.to_json(),
        "rollback" => drain::rollback(s)?.to_json(),
        "rehearse" => {
            let rehearsed = drain::rehearse(s)?;
            return Ok((rehearsed.to_json(), false));
        }
        other => return Err(format!("there is no command {other}").into()),
    };
    Ok((json, false))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn drain_run(
    job: *mut Drain,
    command: *const c_char,
    result: *mut *const c_char,
) -> c_int {
    // SAFETY: the header requires writable memory or NULL.
    if let Some(result) = unsafe { result.as_mut() } {
        *result = ptr::null();
    }
    guard(|| {
        // SAFETY: the header requires a live job, which no other thread changes, and a
        // valid string.
        let (mut settings, command) =
            unsafe { (settings(job)?.clone(), text(command, "command")?) };
        let (on_event, on_progress) = unsafe { ((*job).on_event, (*job).on_progress) };
        settings.events = events(on_event, on_progress);
        let (json, partial) = perform(command, &settings)?;
        // SAFETY: as above. Nobody has the last result any more.
        unsafe {
            (*job).result = c_string(&json);
            if let Some(result) = result.as_mut() {
                *result = (*job).result.as_ptr();
            }
        }
        Ok(if partial { DRAIN_PARTIAL } else { DRAIN_OK })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn drain_cancel(job: *mut Drain) {
    if !job.is_null() {
        // SAFETY: the header requires a live job. This field never changes.
        unsafe { (*ptr::addr_of!((*job).cancel)).cancel() };
    }
}
