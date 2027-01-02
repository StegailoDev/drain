//! Which backups go, and which files with them.

use crate::catalog::{Catalog, PACKS, Run, time_of, valid_name};
use crate::error::Result;
use crate::place::Place;
use crate::settings::Keep;
use crate::sys;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

/// Files without a description belong to a backup that is still being made, or that
/// has failed. After this many seconds, it has failed.
const ABANDONED: i64 = 7 * 86400;

/// Something is written to a file all the time while it is on its way.
const LEFT: Duration = Duration::from_secs(86400);

/// The runs that no rule wants. `runs` are of one series, the newest first.
fn unwanted<'a>(runs: &[&'a Run], keep: &Keep, now: i64) -> Vec<&'a Run> {
    let mut kept: HashSet<&str> = runs.first().map(|r| r.id.as_str()).into_iter().collect();
    // The newest of each of the last `n` periods that have one.
    let mut newest = |n: Option<u32>, period: &dyn Fn(i64) -> i64| {
        let mut last = None;
        let mut left = n.unwrap_or(0);
        for run in runs {
            let this = Some(period(run.time()));
            if this != last {
                if left == 0 {
                    break;
                }
                left -= 1;
                last = this;
                kept.insert(&run.id);
            }
        }
    };
    let day = |time: i64| time.div_euclid(86400);
    newest(keep.last, &|time| time);
    newest(keep.daily, &day);
    // 1970 began on a Thursday; weeks begin on Monday.
    newest(keep.weekly, &|time| (day(time) + 3).div_euclid(7));
    newest(keep.monthly, &|time| {
        let (year, month, _) = sys::civil(day(time));
        year * 12 + month
    });
    newest(keep.yearly, &|time| sys::civil(day(time)).0);
    if let Some(within) = keep.within {
        let since = now - within.as_secs() as i64;
        kept.extend(
            runs.iter()
                .filter(|r| r.time() >= since)
                .map(|r| r.id.as_str()),
        );
    }
    let gone = runs.iter().filter(|r| !kept.contains(r.id.as_str()));
    gone.copied().collect()
}

/// What is to be removed.
#[derive(Debug, Default)]
pub struct Plan {
    pub runs: Vec<Run>,
    /// First the descriptions, so that no backup is left without its files.
    descriptions: Vec<String>,
    files: Vec<String>,
    pub bytes: u64,
}

impl Plan {
    /// Applies `keep` to each name and mode by itself, if `wanted` says so.
    pub fn new(
        catalog: &Catalog,
        keep: &Keep,
        wanted: &dyn Fn(&str, bool) -> bool,
        now: i64,
    ) -> Self {
        if keep.everything() {
            return Self::default();
        }
        let mut series: BTreeMap<_, Vec<&Run>> = BTreeMap::new();
        // Backups of migrations do not count for the rules, unless there are no others.
        let counts = |run: &Run| {
            let mut same = catalog.runs.iter().filter(|r| r.name == run.name);
            run.step.is_none() || same.all(|r| r.step.is_some())
        };
        for run in catalog.runs.iter().filter(|r| counts(r)) {
            if wanted(&run.name, run.incremental) {
                series.entry(run.series()).or_default().push(run);
            }
        }
        let mut gone: Vec<&Run> = series
            .values()
            .flat_map(|runs| unwanted(runs, keep, now))
            .collect();
        // They go when everything that is kept is newer.
        let kept = |r: &&Run| r.step.is_none() && !gone.iter().any(|g| g.label() == r.label());
        let kept: Vec<&Run> = catalog.runs.iter().filter(kept).collect();
        let old = |run: &&Run| {
            let times = kept.iter().filter(|r| r.name == run.name);
            let oldest = times.map(|r| r.time()).min();
            oldest.is_some_and(|oldest| run.time() < oldest)
        };
        let any = |run: &&Run| wanted(&run.name, true) || wanted(&run.name, false);
        let others = catalog.runs.iter().filter(|r| !counts(r));
        let others: Vec<&Run> = others.filter(any).filter(old).collect();
        gone.extend(others);
        let labels: HashSet<String> = gone.iter().map(|r| r.label()).collect();
        let used: HashSet<&str> = catalog
            .runs
            .iter()
            .filter(|r| !labels.contains(&r.label()))
            .flat_map(|r| r.files.iter().map(|f| f.path.as_str()))
            .collect();
        let known: HashSet<String> = catalog.runs.iter().map(Run::label).collect();
        let mut plan = Self {
            descriptions: gone.iter().map(|r| r.description()).collect(),
            ..Self::default()
        };
        for (path, size) in &catalog.files {
            let Some(label) = owner(path) else { continue };
            let abandoned = || {
                let id = &label[label.len() - 16..];
                wanted(&label[..label.len() - 17], path.contains('/'))
                    && !known.contains(label)
                    && time_of(id).is_some_and(|t| t < now - ABANDONED)
            };
            // Packs of a removed run may be needed by a later one, and packs of a run
            // that was removed before by nobody any more.
            let orphan = !used.contains(path.as_str()) && !path.ends_with("/key.age");
            let remove = match labels.contains(label) {
                true => orphan,
                false => {
                    (path.starts_with(PACKS) && known.contains(label) && orphan)
                        || (abandoned() && orphan && !path.ends_with(".json"))
                }
            };
            if remove {
                plan.files.push(path.clone());
                plan.bytes += size;
            }
        }
        // The key of packs goes with the last of them.
        let removed: HashSet<&str> = plan.files.iter().map(String::as_str).collect();
        let mut keys = Vec::new();
        for path in catalog.files.keys() {
            if let Some(dir) = path
                .strip_suffix("key.age")
                .filter(|d| d.starts_with(PACKS))
            {
                let label = dir[PACKS.len() + 1..].trim_end_matches('/');
                let left = catalog.files.keys().any(|other| {
                    other.starts_with(dir) && other != path && !removed.contains(other.as_str())
                });
                let alive = known.contains(label) && !labels.contains(label);
                let old = owner(path).and_then(|l| time_of(&l[l.len() - 16..]));
                if !left
                    && !alive
                    && (labels.contains(label) || old.is_some_and(|t| t < now - ABANDONED))
                {
                    keys.push(path.clone());
                }
            }
        }
        plan.files.extend(keys);
        plan.files.sort();
        plan.runs = gone.into_iter().cloned().collect();
        plan
    }

    pub fn apply(&self, place: &Place) -> Result<()> {
        place.remove(&self.descriptions)?;
        place.remove(&self.files)
    }
}

/// Removes what interrupted backups have left of files that were on their way, if
/// `wanted` says so. Returns how many bytes that are.
pub fn clean(place: &Place, wanted: &dyn Fn(&str, bool) -> bool, dry_run: bool) -> Result<u64> {
    place.clean(LEFT, dry_run, &|path| {
        owner(path).is_some_and(|label| wanted(&label[..label.len() - 17], path.contains('/')))
    })
}

/// `NAME-ID` of the run that has stored a file.
pub fn owner(path: &str) -> Option<&str> {
    let label = match path.split_once('/') {
        Some(("packs", rest)) => rest.split('/').next()?,
        Some(("runs", file)) => file.split_once(".idx")?.0,
        Some(_) => return None,
        None => {
            // NAME may contain dots, but no ID can be part of an ending.
            let at = path.match_indices('-').find(|(at, _)| {
                let id = path.get(at + 1..at + 17);
                id.is_some_and(|id| time_of(id).is_some())
            })?;
            &path[..at.0 + 17]
        }
    };
    let cut = label.len().checked_sub(17)?;
    let (name, id) = (label.get(..cut)?, label.get(cut + 1..)?);
    (label.as_bytes()[cut] == b'-' && valid_name(name) && time_of(id).is_some()).then_some(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Part, StoredFile, id_of};
    use std::time::Duration;

    fn run(name: &str, time: i64, files: &[&str]) -> Run {
        let incremental = files.iter().any(|f| f.starts_with(PACKS));
        Run {
            name: name.into(),
            id: id_of(time),
            incremental,
            engine: "sqlite".into(),
            version: String::new(),
            source: String::new(),
            parts: vec![Part::new(None, "db", "db")],
            files: files
                .iter()
                .map(|path| StoredFile {
                    path: path.to_string(),
                    size: 1,
                    hash: String::new(),
                })
                .collect(),
            stored: 0,
            encrypted: false,
            step: None,
        }
    }

    const DAY: i64 = 86400;
    /// 2026-12-31, a Thursday.
    const NOW: i64 = 20_818 * DAY + 3600;

    #[test]
    fn rules() {
        // Two a day for 60 days.
        let runs: Vec<Run> = (0..120).map(|i| run("a", NOW - i * DAY / 2, &[])).collect();
        let all: Vec<&Run> = runs.iter().collect();
        let left = |keep: Keep| {
            let gone = unwanted(&all, &keep, NOW).len();
            all.len() - gone
        };
        let keep = Keep::default();
        assert_eq!(
            left(Keep {
                last: Some(5),
                ..keep.clone()
            }),
            5
        );
        assert_eq!(
            left(Keep {
                daily: Some(7),
                ..keep.clone()
            }),
            7
        );
        assert_eq!(
            left(Keep {
                weekly: Some(4),
                ..keep.clone()
            }),
            4
        );
        // Only two months have any.
        assert_eq!(
            left(Keep {
                monthly: Some(6),
                ..keep.clone()
            }),
            2
        );
        assert_eq!(
            left(Keep {
                yearly: Some(6),
                ..keep.clone()
            }),
            1
        );
        let within = Some(Duration::from_secs(10 * 86400));
        assert_eq!(
            left(Keep {
                within,
                ..keep.clone()
            }),
            21
        );
        // The first of each is the newest one, so they overlap.
        let both = Keep {
            last: Some(1),
            daily: Some(3),
            weekly: Some(2),
            ..keep.clone()
        };
        assert_eq!(left(both), 4);
        // The newest stays, however old it is.
        let within = Some(Duration::from_secs(1));
        assert_eq!(
            unwanted(&all[50..], &Keep { within, ..keep }, NOW).len(),
            69
        );
    }

    #[test]
    fn migrations() {
        let step = |day: i64| Run {
            step: Some("0001-x a b before".into()),
            ..run("a", NOW - day * DAY - 60, &[])
        };
        let mut runs = vec![step(1), step(2), step(3), step(9)];
        let keep = Keep {
            daily: Some(3),
            ..Keep::default()
        };
        let gone = |runs: &[Run]| {
            let catalog = Catalog {
                runs: runs.to_vec(),
                files: Default::default(),
            };
            let plan = Plan::new(&catalog, &keep, &|_, incremental| incremental, NOW);
            let all = plan.runs.iter().map(|r| (r.step.is_some(), r.id.clone()));
            all.collect::<Vec<_>>()
        };
        assert!(gone(&runs).is_empty());
        let nightly = (0..5).map(|day| Run {
            incremental: true,
            ..run("a", NOW - day * DAY, &[])
        });
        runs.extend(nightly);
        runs.sort_by_key(|r| std::cmp::Reverse(r.time()));
        let id = |time| id_of(time);
        assert_eq!(
            gone(&runs),
            [
                (false, id(NOW - 3 * DAY)),
                (false, id(NOW - 4 * DAY)),
                (true, id(NOW - 2 * DAY - 60)),
                (true, id(NOW - 3 * DAY - 60)),
                (true, id(NOW - 9 * DAY - 60)),
            ]
        );
    }

    #[test]
    fn owners() {
        let label = "my-app.v2-20261231T030000Z";
        for path in [
            "{}.sql.zst",
            "{}-other.dump",
            "packs/{}/00001",
            "packs/{}/key.age",
            "runs/{}.idx.age",
        ] {
            assert_eq!(owner(&path.replace("{}", label)), Some(label), "{path}");
        }
        for path in ["notes.txt", "x/y", "packs/a/b", "runs/x.json", "a-b.dump"] {
            assert_eq!(owner(path), None, "{path}");
        }
    }

    #[test]
    fn packs_are_shared() {
        let ids: Vec<String> = [3, 2, 1].iter().map(|d| id_of(NOW - d * DAY)).collect();
        let pack = |i: usize, n: u32| format!("packs/a-{}/{n:05}.age", ids[i]);
        let key = |i: usize| format!("packs/a-{}/key.age", ids[i]);
        let idx = |i: usize| format!("runs/a-{}.idx.age", ids[i]);
        let (p01, p02, p11, p21) = (pack(0, 1), pack(0, 2), pack(1, 1), pack(2, 1));
        let runs = vec![
            run("a", NOW - DAY, &[&idx(2), &p01, &p21]),
            run("a", NOW - 2 * DAY, &[&idx(1), &p01, &p11]),
            run("a", NOW - 3 * DAY, &[&idx(0), &p01, &p02]),
        ];
        let old = format!("packs/a-{}/00001", id_of(NOW - 30 * DAY));
        let new = format!("packs/a-{}/00001", id_of(NOW - 60));
        let other = format!("packs/b-{}/00001", id_of(NOW - 30 * DAY));
        let mut files: Vec<String> =
            vec![p01, p02.clone(), p11.clone(), p21, old.clone(), new, other];
        files.extend((0..3).flat_map(|i| [key(i), idx(i)]));
        files.push("notes.txt".into());
        let catalog = Catalog {
            runs,
            files: files.into_iter().map(|f| (f, 1)).collect(),
        };
        let keep = Keep {
            last: Some(1),
            ..Keep::default()
        };
        let plan = Plan::new(&catalog, &keep, &|n, i| n == "a" && i, NOW);
        assert_eq!(plan.runs.len(), 2);
        let mut expected = vec![p02, p11, old, key(1), idx(0), idx(1)];
        expected.sort();
        assert_eq!(plan.files, expected);
        // Full backups are another series.
        assert!(
            Plan::new(&catalog, &keep, &|n, i| n == "a" && !i, NOW)
                .runs
                .is_empty()
        );
        assert!(
            Plan::new(&catalog, &Keep::default(), &|_, _| true, NOW)
                .files
                .is_empty()
        );
    }
}
