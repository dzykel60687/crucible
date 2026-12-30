//! The list of plugins installed on this machine, kept between runs.
//!
//! Finding out what a plugin is means loading it, which for a big sampled instrument takes
//! seconds, so the answer is kept in a file (`plugins.json` in the per-user data folder) and a
//! plugin is asked again only when its file on disk has changed. Each plugin is asked in a child
//! process (`probe_isolated`), so one that crashes or hangs costs only its own row.
//!
//! A project names a plugin by its class id, never by a path (`02-architecture.md`); this list
//! is how each machine turns the id into the file to load.
//!
//! Portability: no OS code. Which folders to look in comes from `plugin_paths` (seam 2).

use crate::{ProbeCommand, ProbeOutcome, find_bundles, probe_isolated};
use crucible_diagnostics::{self as diag, Code, DawError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Folders to look in instead of the system's own, separated like `PATH`. For tests, and for a
/// machine whose plugins live somewhere unusual.
pub const FOLDERS_ENV: &str = "CRUCIBLE_VST3_PATH";
/// Where to keep the list instead of the per-user data folder. For tests.
pub const FILE_ENV: &str = "CRUCIBLE_PLUGIN_CATALOG";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Catalog {
    pub plugins: Vec<Item>,
    /// Bundles that could not be asked, and why.
    #[serde(default)]
    pub failed: Vec<Failed>,
    /// Plugin files, and folders of them, outside the usual folders that the person pointed at.
    #[serde(default)]
    pub extra: Vec<PathBuf>,
    /// Folders the last scan looked in, and whether each exists.
    #[serde(default)]
    pub folders: Vec<(PathBuf, bool)>,
    /// When the last scan ran, in seconds since 1970. `None`: never, or never to its end.
    #[serde(default)]
    pub scanned: Option<u64>,
    /// Plugins that are here more than once, by class id, and the file the person chose, or the one that
    /// works, if a newer one would not start (`instrument.set`).
    #[serde(default)]
    pub chosen: Vec<(String, PathBuf)>,
    /// How well the last whole scan asked: `SCANNER` then.
    #[serde(default)]
    pub scanner: u32,
}

/// 2 since 2026-12-28: it asks every plugin in a file what it is, not the first alone, and lists one that
/// only fails when it is taken down. A list from before that is asked again where it may be wrong.
const SCANNER: u32 = 2;

/// What a scan is asking now: which one, of how many, its name. For whoever shows the list meanwhile.
static ASKING: Mutex<Option<(usize, usize, String)>> = Mutex::new(None);

pub fn asking() -> Option<(usize, usize, String)> {
    ASKING.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// The list is read, changed and written by a scan and by the person's commands at the same time.
static WRITING: Mutex<()> = Mutex::new(());

/// One plugin. A bundle holding several plugins gives several items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// VST3 sub-categories, e.g. "Instrument|Synth".
    pub category: String,
    pub class_id: String,
    pub is_instrument: bool,
    pub has_editor: bool,
    pub path: PathBuf,
    /// The bundle's file as it was when asked: size and modified time.
    pub stamp: (u64, u64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub path: PathBuf,
    pub why: String,
    pub stamp: (u64, u64),
}

/// What a scan did, for its reply.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Scanned {
    pub bundles: usize,
    pub asked: usize,
    pub kept: usize,
    pub failed: usize,
    pub seconds: f64,
}

pub fn file() -> Option<PathBuf> {
    std::env::var_os(FILE_ENV).map(PathBuf::from).or_else(|| Some(diag::data_dir()?.join("plugins.json")))
}

/// The list as last saved. Empty if there is none yet or it cannot be read.
pub fn load() -> Catalog {
    file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(c: &Catalog) -> Result<(), DawError> {
    let file = file().ok_or_else(|| DawError::new(Code::FileWrite, "no per-user folder to keep the plugin list in"))?;
    let fail = |e: std::io::Error| DawError::new(Code::FileWrite, format!("{}: {e}", file.display()));
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    diag::files::save(&file, serde_json::to_string_pretty(c).unwrap_or_default().as_bytes()).map_err(fail)
}

/// The folders a scan looks in.
pub fn folders() -> Vec<PathBuf> {
    match std::env::var_os(FOLDERS_ENV) {
        Some(v) => std::env::split_paths(&v).collect(),
        None => crate::plugin_paths::standard_vst3_folders(),
    }
}

/// Size and modified time of the plugin's binary: of the bundle's newest file, two levels in
/// (`Contents/<system>/<binary>`), or of the bundle itself when it is a single file.
pub(crate) fn stamp(bundle: &Path) -> (u64, u64) {
    fn of(p: &Path) -> (u64, u64) {
        p.metadata().map_or((0, 0), |m| (m.len(), m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())))
    }
    fn walk(dir: &Path, depth: u8, best: &mut (u64, u64)) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth > 0 {
                    walk(&p, depth - 1, best);
                }
            } else {
                let s = of(&p);
                if s.1 > best.1 || (s.1 == best.1 && s.0 > best.0) {
                    *best = s;
                }
            }
        }
    }
    if bundle.is_file() {
        return of(bundle);
    }
    let mut best = (0, 0);
    walk(bundle, 3, &mut best);
    best
}

fn items(s: &crate::PluginSummary, stamp: (u64, u64)) -> Vec<Item> {
    let first = Item { name: s.name.clone(), vendor: s.vendor.clone(), version: s.version.clone(), category: s.category.clone(), class_id: s.class_id.clone(), is_instrument: s.is_instrument, has_editor: s.has_editor, path: s.path.clone(), stamp };
    let mut out = vec![first.clone()];
    for c in &s.classes {
        // The one described above is in the list too, and some files name one twice.
        if !out.iter().any(|i| i.class_id.eq_ignore_ascii_case(&c.class_id)) {
            out.push(Item { name: c.name.clone(), version: c.version.clone(), category: c.category.clone(), class_id: c.class_id.clone(), is_instrument: c.is_instrument(), ..first.clone() });
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn items_for_test(s: &crate::PluginSummary) -> Vec<Item> {
    items(s, (0, 0))
}

/// Which plugins a scan asks what they are; the others it knows from last time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// The new and the changed ones.
    New,
    /// Those, and the ones that could not be read: what kept them from it may be gone (a licence
    /// installed since, a busy disk).
    Failed,
    All,
}

impl Ask {
    /// Whether to ask one that is `known` from last time, could not be read then (`bad`), or neither.
    fn asks(self, known: bool, bad: bool) -> bool {
        match self {
            Ask::New => !known && !bad,
            Ask::Failed => !known,
            Ask::All => true,
        }
    }
}

/// Look for plugins and ask them what they are.
/// `progress(done, total, bundle)` is called before each bundle is asked.
pub fn scan(probe: &ProbeCommand, timeout: Duration, ask: Ask, progress: &mut dyn FnMut(usize, usize, &Path)) -> Result<(Catalog, Scanned), DawError> {
    let t0 = Instant::now();
    let old = load();
    let is_bundle = |p: &PathBuf| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3"));
    let mut look_in = folders();
    look_in.extend(old.extra.iter().filter(|p| !is_bundle(p)).cloned());
    let (reports, mut bundles) = find_bundles(&look_in);
    bundles.extend(old.extra.iter().filter(|p| is_bundle(p) && p.exists()).cloned());
    bundles.sort();
    bundles.dedup();
    let mut new = Catalog { folders: reports.iter().map(|r| (r.folder.clone(), r.exists)).collect(), scanned: old.scanned, scanner: old.scanner, ..Catalog::default() };
    // What was asked so far goes into the file at once, with what was known of the others: the first
    // scan of a PC takes minutes, and one that was cut short began again from nothing until 2026-12-28.
    let keep = |new: &Catalog, to_come: &[PathBuf]| -> Result<Catalog, DawError> {
        let _writing = WRITING.lock().unwrap_or_else(|p| p.into_inner());
        // The person may have pointed at a folder or a file meanwhile.
        let now = load();
        let mut c = Catalog { extra: now.extra, chosen: now.chosen, ..new.clone() };
        let mine = |p: &PathBuf| bundles.contains(p) && !to_come.contains(p);
        c.plugins.extend(now.plugins.into_iter().filter(|p| to_come.contains(&p.path) || (!mine(&p.path) && c.extra.contains(&p.path))));
        c.failed.extend(now.failed.into_iter().filter(|f| to_come.contains(&f.path)));
        c.plugins.sort_by(|a, b| (a.name.to_lowercase(), &a.vendor).cmp(&(b.name.to_lowercase(), &b.vendor)));
        save(&c)?;
        Ok(c)
    };
    let mut done = Scanned { bundles: bundles.len(), ..Scanned::default() };
    for (i, b) in bundles.iter().enumerate() {
        let st = stamp(b);
        let mut known: Vec<Item> = old.plugins.iter().filter(|p| p.path == *b && p.stamp == st).cloned().collect();
        let mut known_bad = old.failed.iter().find(|f| f.path == *b && f.stamp == st);
        if old.scanner < SCANNER {
            known_bad = None;
            if known.iter().any(|p| p.category.is_empty()) {
                known.clear();
            }
        }
        if !ask.asks(!known.is_empty(), known_bad.is_some()) {
            if known.is_empty() {
                new.failed.extend(known_bad.cloned());
                done.failed += 1;
            }
            done.kept += known.len();
            new.plugins.extend(known);
            continue;
        }
        progress(i, bundles.len(), b);
        let name = b.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        *ASKING.lock().unwrap_or_else(|p| p.into_inner()) = Some((i + 1, bundles.len(), name));
        done.asked += 1;
        let t = Instant::now();
        match probe_isolated(b, probe, timeout) {
            ProbeOutcome::Ok(s) => {
                diag::info(format!("plugin scan: {} is {} by {} ({}), asked in {:.1} s", b.display(), s.name, s.vendor, s.category, t.elapsed().as_secs_f64()));
                new.plugins.extend(items(&s, st));
            }
            other => {
                let (code, why) = match other {
                    ProbeOutcome::Failed { detail, .. } => (Code::PluginLoadFailed, detail),
                    ProbeOutcome::Crashed { detail, .. } => (Code::PluginCrashed, detail),
                    ProbeOutcome::TimedOut { after_secs, .. } => (Code::PluginTimedOut, format!("no answer after {after_secs} s")),
                    ProbeOutcome::Ok(_) => unreachable!(),
                };
                diag::warn(code, format!("plugin scan: {}: {why}", b.display()));
                new.failed.push(Failed { path: b.clone(), why: format!("{} {why}", code.id()), stamp: st });
                done.failed += 1;
            }
        }
        let _ = keep(&new, &bundles[i + 1..]); // the last one, below, says so if it cannot be written
    }
    *ASKING.lock().unwrap_or_else(|p| p.into_inner()) = None;
    new.scanned = Some(std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()));
    new.scanner = SCANNER;
    let new = keep(&new, &[])?;
    done.seconds = t0.elapsed().as_secs_f64();
    Ok((new, done))
}

/// Of a plugin that is here more than once, this file is the one to load.
pub fn choose(class_id: &str, path: &Path) -> Result<(), DawError> {
    let _writing = WRITING.lock().unwrap_or_else(|p| p.into_inner());
    let mut c = load();
    if c.plugins.iter().filter(|p| p.class_id.eq_ignore_ascii_case(class_id)).count() < 2 {
        return Ok(());
    }
    c.chosen.retain(|(id, _)| !id.eq_ignore_ascii_case(class_id));
    c.chosen.push((class_id.to_string(), path.to_path_buf()));
    save(&c)
}

/// Remember a folder of plugins (or one plugin's file) outside the usual folders, for every
/// scan from now on. The caller scans afterwards.
pub fn add_place(place: &Path) -> Result<(), DawError> {
    if !place.exists() {
        return Err(DawError::new(Code::FileRead, format!("{} does not exist", place.display())));
    }
    let _writing = WRITING.lock().unwrap_or_else(|p| p.into_inner());
    let mut c = load();
    if !c.extra.iter().any(|e| e == place) && !folders().iter().any(|f| f == place) {
        c.extra.push(place.to_path_buf());
        save(&c)?;
    }
    Ok(())
}

/// A bundle the person pointed at: ask it, add it to the list, and remember where it is.
pub fn add(bundle: &Path, probe: &ProbeCommand, timeout: Duration) -> Result<Vec<Item>, DawError> {
    add_probed(bundle, probe_isolated(bundle, probe, timeout))
}

/// `add`, for a bundle that has been asked already.
pub fn add_probed(bundle: &Path, outcome: ProbeOutcome) -> Result<Vec<Item>, DawError> {
    let found = match outcome {
        ProbeOutcome::Ok(s) => items(&s, stamp(bundle)),
        ProbeOutcome::Failed { detail, .. } => return Err(DawError::new(Code::PluginLoadFailed, format!("{}: {detail}", bundle.display()))),
        ProbeOutcome::Crashed { detail, .. } => return Err(DawError::new(Code::PluginCrashed, format!("{}: {detail}", bundle.display()))),
        ProbeOutcome::TimedOut { after_secs, .. } => return Err(DawError::new(Code::PluginTimedOut, format!("{}: no answer after {after_secs} s", bundle.display()))),
    };
    let _writing = WRITING.lock().unwrap_or_else(|p| p.into_inner());
    let mut c = load();
    c.plugins.retain(|p| p.path != bundle);
    c.failed.retain(|f| f.path != bundle);
    c.plugins.extend(found.iter().cloned());
    c.plugins.sort_by(|a, b| (a.name.to_lowercase(), &a.vendor).cmp(&(b.name.to_lowercase(), &b.vendor)));
    if !folders().iter().any(|f| bundle.starts_with(f)) && !c.extra.iter().any(|e| e == bundle) {
        c.extra.push(bundle.to_path_buf());
    }
    save(&c)?;
    Ok(found)
}

/// "2.10.1" as numbers, so that it comes after "2.9".
fn numbers(version: &str) -> Vec<u64> {
    version.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
}

impl Catalog {
    /// The plugin with this class id. One that is here more than once (an update that left the old
    /// file behind): the file the person chose, else the highest version, else the newest file.
    /// (Until 2026-12-28 the first in the list, whichever was clicked.)
    pub fn best(&self, class_id: &str) -> Option<&Item> {
        let chosen = self.chosen.iter().find(|(id, _)| id.eq_ignore_ascii_case(class_id)).map(|(_, path)| path);
        self.plugins.iter().filter(|p| p.class_id.eq_ignore_ascii_case(class_id)).max_by_key(|p| (Some(&p.path) == chosen, numbers(&p.version), p.stamp.1))
    }

    /// Each plugin once.
    pub fn each(&self) -> impl Iterator<Item = &Item> {
        self.plugins.iter().filter(|p| self.best(&p.class_id).is_some_and(|b| std::ptr::eq(*p, b)))
    }

    /// The other files that hold this plugin too.
    pub fn also(&self, one: &Item) -> Vec<&Path> {
        self.plugins.iter().filter(|p| p.class_id.eq_ignore_ascii_case(&one.class_id) && p.path != one.path).map(|p| p.path.as_path()).collect()
    }

    /// The plugin a person or a project means: by class id, else by exact name, else by the one
    /// name that contains the text.
    pub fn find(&self, what: &str) -> Result<&Item, DawError> {
        if let Some(p) = self.best(what) {
            return Ok(p);
        }
        let lower = what.to_lowercase();
        let exact: Vec<&Item> = self.each().filter(|p| p.name.to_lowercase() == lower).collect();
        let hits = if exact.is_empty() { self.each().filter(|p| p.name.to_lowercase().contains(&lower)).collect() } else { exact };
        match hits.as_slice() {
            [one] => Ok(one),
            [] => Err(DawError::new(Code::PluginNotFound, format!("'{what}' is not among the {} plugins found on this machine{}", self.plugins.len(), if self.scanned.is_none() { " (it has not been scanned yet: plugin.scan)" } else { "" }))),
            many => Err(DawError::new(Code::PluginAmbiguous, format!("'{what}' matches: {}", many.iter().take(8).map(|p| format!("{} by {}", p.name, p.vendor)).collect::<Vec<_>>().join("; ")))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Ask, Catalog, Item};

    /// The same plugin in two files: the newer one, unless the person chose the other.
    #[test]
    fn of_two_copies_the_newer_one_is_meant() {
        let item = |path: &str, version: &str, when| Item { name: "Keys".into(), vendor: "V".into(), version: version.into(), category: "Instrument".into(), class_id: "AB".into(), is_instrument: true, has_editor: true, path: path.into(), stamp: (1, when) };
        let mut c = Catalog { plugins: vec![item("old.vst3", "2.9", 9), item("new.vst3", "2.10.1", 3), item("same.vst3", "2.10.1", 2)], ..Catalog::default() };
        assert_eq!(c.find("ab").unwrap().path.to_str(), Some("new.vst3"));
        assert_eq!(c.find("keys").unwrap().path.to_str(), Some("new.vst3"), "by name there is one, not three");
        assert_eq!((c.each().count(), c.also(c.best("AB").unwrap()).len()), (1, 2));
        c.chosen = vec![("ab".into(), "old.vst3".into())];
        assert_eq!(c.find("AB").unwrap().path.to_str(), Some("old.vst3"));
        c.chosen = vec![("ab".into(), "gone.vst3".into())];
        assert_eq!(c.find("AB").unwrap().path.to_str(), Some("new.vst3"));
    }

    /// Known from last time, could not be read then, new: who is asked again.
    #[test]
    fn a_scan_asks_only_whom_it_must() {
        let asked = |a: Ask| [(true, false), (false, true), (false, false)].map(|(known, bad)| a.asks(known, bad));
        assert_eq!(asked(Ask::New), [false, false, true]);
        assert_eq!(asked(Ask::Failed), [false, true, true], "\"Scan again\": what failed may work now");
        assert_eq!(asked(Ask::All), [true, true, true]);
    }
}
