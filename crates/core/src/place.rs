//! The place where backups are kept: a directory, another computer or S3. All of it
//! goes through dsync, and nothing there is ever changed, only added and removed.

use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::settings::Settings;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Paths below the place, and sizes.
pub type Listing = HashMap<String, u64>;

#[derive(Clone)]
pub struct Place {
    url: String,
    cfg: dsync::Config,
    ctx: Ctx,
}

fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<std::io::Result<tokio::runtime::Runtime>> = OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(32)
            .thread_name("drain-net")
            .enable_all()
            .build()
    });
    runtime
        .as_ref()
        .map_err(|e| err!(Other, "cannot start threads: {e}"))
}

/// Does something with dsync, until the job has to stop.
pub fn block_on<T>(ctx: &Ctx, work: impl Future<Output = dsync::Result<T>>) -> Result<T> {
    ctx.check()?;
    let stopped = async {
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if let Err(e) = ctx.check() {
                return e;
            }
        }
    };
    runtime()?.block_on(async {
        tokio::select! {
            result = work => Ok(result?),
            e = stopped => Err(e),
        }
    })
}

impl Place {
    pub fn new(url: &str, settings: &Settings, ctx: &Ctx) -> Result<Self> {
        use dsync::Location::{Local, Web};
        let url = match url.trim_end_matches(['/', '\\']) {
            "" => bail!(Usage, "{url:?} is no place for backups"),
            url => url.to_string(),
        };
        match dsync::Location::parse(&url)? {
            Web(_) => bail!(Usage, "backups cannot be stored on a web server: {url}"),
            Local(path) if Path::new(&path).is_file() => {
                bail!(Usage, "{path} is a file, not a directory with backups")
            }
            _ => {}
        }
        let mut cfg = settings.place.clone();
        // A backup that is reported as done has to survive a power failure.
        cfg.options.fsync = true;
        cfg.options.dry_run = false;
        // It is compressed already.
        cfg.options.compress_level = 0;
        Ok(Self {
            url,
            cfg,
            ctx: ctx.clone(),
        })
    }

    /// For cleaning up after a job that was stopped.
    pub fn unlimited(&self) -> Self {
        Self {
            ctx: Ctx::new(Default::default(), Default::default(), None),
            ..self.clone()
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Names the place in the cache.
    pub fn id(&self) -> String {
        let url = match dsync::Location::parse(&self.url) {
            Ok(dsync::Location::Local(path)) => {
                std::path::absolute(&path).map_or(path, |path| path.to_string_lossy().into_owned())
            }
            _ => self.url.clone(),
        };
        let endpoint = self.cfg.s3_endpoint.as_deref().unwrap_or_default();
        let hash = blake3::hash(format!("{url}\0{endpoint}").as_bytes());
        hash.to_hex()[..16].to_string()
    }

    fn run<T>(&self, work: impl Future<Output = dsync::Result<T>>) -> Result<T> {
        block_on(&self.ctx, work)
    }

    /// All files there. A place that does not exist yet has none; but a bucket is not
    /// made by storing something in it.
    pub fn list(&self) -> Result<Listing> {
        match self.run(dsync::list_async(&self.url, &self.cfg)) {
            Ok(entries) => Ok(entries.into_iter().map(|e| (e.path, e.size)).collect()),
            Err(e) if e.kind() == crate::ErrorKind::NotFound && !self.url.starts_with("s3://") => {
                Ok(Listing::new())
            }
            Err(e) => Err(e.context(&self.url)),
        }
    }

    /// Runs dsync, and makes errors about single files errors of the whole.
    fn sync(&self, src: &str, dst: &str, mut cfg: dsync::Config) -> Result<()> {
        let warnings = Arc::new(Mutex::new(Vec::new()));
        cfg.events = dsync::Events::new({
            let warnings = warnings.clone();
            move |event| {
                if let dsync::Event::Warning(text) = event
                    && let Ok(mut all) = warnings.lock()
                {
                    all.push(text.to_string());
                }
            }
        });
        let report = self
            .run(dsync::sync_async(src, dst, &cfg))
            .context(&self.url)?;
        let warnings = warnings
            .lock()
            .map(|all| all.join("; "))
            .unwrap_or_default();
        match report.errors() {
            0 if warnings.is_empty() => {}
            0 => self.ctx.info(format!("{}: {warnings}", self.url)),
            _ => bail!(Other, "{}: {warnings}", self.url),
        }
        Ok(())
    }

    /// Stores what is in the local directory `dir`.
    pub fn put(&self, dir: &Path) -> Result<()> {
        self.ctx.check()?;
        if let dsync::Location::Local(path) = dsync::Location::parse(&self.url)? {
            std::fs::create_dir_all(&path).context(&path)?;
        }
        let src = format!("{}/", dir.to_string_lossy());
        self.sync(&src, &format!("{}/", self.url), self.cfg.clone())
    }

    /// Fetches files, given with their sizes, into the local directory `dir`, where
    /// they have the same paths. `all` is what [`list`](Self::list) has found.
    pub fn get(&self, paths: &[&str], all: &Listing, dir: &Path) -> Result<()> {
        let mut dirs: BTreeMap<&str, HashSet<&str>> = BTreeMap::new();
        for path in paths {
            if !all.contains_key(*path) {
                bail!(Corrupt, "{}/{path} is missing", self.url);
            }
            let (parent, _) = path.rsplit_once('/').unwrap_or(("", path));
            dirs.entry(parent).or_default().insert(path);
        }
        for (parent, wanted) in dirs {
            let to = dir.join(parent);
            std::fs::create_dir_all(&to)?;
            let to = format!("{}/", to.to_string_lossy());
            if parent.is_empty() {
                // There may be anything around them.
                for path in wanted {
                    self.sync(&format!("{}/{path}", self.url), &to, self.cfg.clone())?;
                }
                continue;
            }
            let mut cfg = self.cfg.clone();
            let below = format!("{parent}/");
            for path in all.keys().filter(|path| !wanted.contains(path.as_str())) {
                if let Some(name) = path.strip_prefix(&below) {
                    cfg.options.excludes.push(format!("/{name}"));
                }
            }
            self.sync(&format!("{}/{parent}/", self.url), &to, cfg)?;
        }
        for path in paths {
            let size = std::fs::metadata(dir.join(path)).map(|m| m.len()).ok();
            if size != all.get(*path).copied() {
                bail!(Corrupt, "{}/{path} could not be fetched", self.url);
            }
        }
        Ok(())
    }

    /// Makes the local directory `to` the same as the directory `dir` there, except
    /// for files that `exclude` matches.
    pub fn mirror(&self, dir: &str, exclude: &str, to: &Path) -> Result<()> {
        std::fs::create_dir_all(to).context(to.display())?;
        let mut cfg = self.cfg.clone();
        cfg.options.delete = true;
        cfg.options.fsync = false;
        cfg.options.excludes.push(exclude.into());
        let to = format!("{}/", to.to_string_lossy());
        self.sync(&format!("{}/{dir}/", self.url), &to, cfg)
    }

    pub fn remove(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let work = dsync::remove_async(&self.url, paths, &self.cfg);
        match self.run(work).context(&self.url)?.errors() {
            0 => Ok(()),
            n => Err(err!(Other, "{}: {n} files could not be removed", self.url)),
        }
    }
}
