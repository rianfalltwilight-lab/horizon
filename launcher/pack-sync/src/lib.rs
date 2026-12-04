//! Keeps a Java instance in step with a pack published by the SCEX player updater
//! (`server-manifest.json`, format 2), as its `player-update-generic.py` does: the same state,
//! backups and lock, so the launcher and the updater's scripts can take turns on one instance.
//!
//! What this first version does: fetch the manifest (the instance's addresses, the last good one
//! first; the pack's own copy when none answers), install what changed (official copies first,
//! then the pack's server), each file checked against its SHA-1 and moved into place whole, the
//! file it replaces backed up; keep what the player changed or deleted where the pack asks to;
//! remove the pack's own files it dropped (unless the player changed them) and the files this
//! system leaves out. Adopting stray copies, forced deletions, options and the server list,
//! parallel and resumed downloads and mirrors come next (docs/rekindle-pack-sync.md).
pub mod fetch;
pub mod manifest;
pub mod paths;
pub mod state;

use manifest::Manifest;
use paths::{glob_match, join_safe};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The files that may hold an instance's update addresses, in the updater's order.
const URL_FILES: [&str; 5] = [
    "UPDATE-URL.txt",
    "PORTABLE-UPDATE-URL.txt",
    "TFCR-update-url.txt",
    "_updater/UPDATE-URL.txt",
    "_updater/PORTABLE-UPDATE-URL.txt",
];

/// Why a sync stopped. The launcher words each one for the player.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// No address configured and no address file in the instance.
    NoSource,
    /// No address answered with a manifest: how many were tried, and the last reason.
    Unreachable {
        tried: usize,
        reason: String,
    },
    BadManifest(String),
    /// A path that would leave the instance or pass through a link.
    UnsafePath(String),
    /// The updater's scripts (or another launcher window) are updating this instance.
    Busy,
    /// The sync state and its backup can't be read.
    State(String),
    /// A file could not be downloaded from any source.
    Download {
        path: String,
        reason: String,
    },
    /// A file on this computer could not be read or written (in use by the game, no permission).
    Io(String, String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoSource => write!(f, "no update address"),
            Error::Unreachable { tried, reason } => {
                write!(f, "no update address answered ({tried} tried): {reason}")
            }
            Error::BadManifest(e) => write!(f, "invalid manifest: {e}"),
            Error::UnsafePath(p) => write!(f, "unsafe path: {p}"),
            Error::Busy => write!(f, "another update of this instance is running"),
            Error::State(e) => write!(f, "{e}"),
            Error::Download { path, reason } => write!(f, "{path}: {reason}"),
            Error::Io(path, e) => write!(f, "{path}: {e}"),
        }
    }
}

/// How far a sync is.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Fetching,
    /// Comparing the instance's files with the manifest.
    Checking,
    /// The `done`th of `total` files to download, and its path.
    Downloading {
        done: usize,
        total: usize,
        path: String,
    },
}

/// What a sync did.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub pack_name: String,
    pub version: String,
    pub previous_version: String,
    pub downloaded: usize,
    pub skipped: usize,
    pub preserved: usize,
    pub removed: usize,
    /// This version's notes, when anything changed.
    pub notes: Vec<String>,
    /// Files kept as the player changed them though the pack changed them too.
    pub conflicts: Vec<String>,
    /// No address answered: the pack's own manifest was used, and missing files wait.
    pub offline: bool,
    /// Where replaced and removed files went, if any did.
    pub backups: Option<PathBuf>,
}

/// What a source offers, without changing anything.
#[derive(Debug, Clone)]
pub struct Available {
    pub pack_name: String,
    pub version: String,
    /// The version the instance last synced, if any.
    pub installed: String,
    pub notes: Vec<String>,
}

/// The instance's update addresses: `configured` (one or more lines) when it holds any, else
/// the ones its address files hold.
pub fn addresses(root: &Path, configured: &str) -> Vec<String> {
    let mut raw = lines(configured);
    if raw.is_empty() {
        for rel in URL_FILES {
            if let Ok(text) = std::fs::read_to_string(root.join(rel)) {
                raw.extend(lines(text.trim_start_matches('\u{feff}')));
            }
        }
    }
    let mut seen = HashSet::new();
    raw.retain(|u| seen.insert(u.to_lowercase()));
    raw
}

fn lines(text: &str) -> Vec<String> {
    text.replace('\r', "\n")
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// Public addresses first, the last one that answered leading; private ones (a LAN) after.
fn ordered(urls: &[String], last_good: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |u: &str| {
        if !u.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(u)) {
            out.push(u.to_owned());
        }
    };
    let public: Vec<&String> = urls.iter().filter(|u| !fetch::is_private(u)).collect();
    let candidates: Vec<&String> = if public.is_empty() {
        urls.iter().collect()
    } else {
        public
    };
    if candidates.iter().any(|u| *u == last_good) && !fetch::is_private(last_good) {
        add(last_good);
    }
    for u in &candidates {
        add(u);
    }
    for u in urls.iter().filter(|u| fetch::is_private(u)) {
        add(u);
    }
    out
}

/// The SHA-1 of the file at `path`, lower-case hex.
pub fn sha1_file(path: &Path) -> std::io::Result<String> {
    use sha1::{Digest, Sha1};
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha1::new();
    std::io::copy(&mut file, &mut hash)?;
    Ok(fetch::hex(&hash.finalize()))
}

fn canonical(root: &Path) -> Result<PathBuf, Error> {
    std::fs::canonicalize(root).map_err(|e| Error::Io(root.display().to_string(), e.to_string()))
}

/// The manifest from the first address that answers with one; the pack's own copy in the
/// instance when none does (`true`: offline).
fn fetch_manifest(
    net: &fetch::Net,
    root: &Path,
    urls: &[String],
) -> Result<(Manifest, String, bool), Error> {
    let mut last = String::new();
    for url in urls {
        match net.manifest(url).and_then(|b| Manifest::parse(&b)) {
            Ok(m) => return Ok((m, url.clone(), false)),
            Err(e) => last = format!("{}: {e}", fetch::mask(url)),
        }
    }
    if let Some(m) = std::fs::read(root.join("server-manifest.json"))
        .ok()
        .and_then(|b| Manifest::parse(&b).ok())
    {
        return Ok((m, urls[0].clone(), true));
    }
    Err(Error::Unreachable {
        tried: urls.len(),
        reason: last,
    })
}

/// What the instance's source offers now.
pub fn check(root: &Path, configured: &str) -> Result<Available, Error> {
    let root = canonical(root)?;
    let urls = addresses(&root, configured);
    if urls.is_empty() {
        return Err(Error::NoSource);
    }
    let state = state::read(&root).map_err(Error::State)?;
    let urls = ordered(&urls, &state.last_url());
    let (m, _, offline) = fetch_manifest(&fetch::Net::new(), &root, &urls)?;
    if offline {
        return Err(Error::Unreachable {
            tried: urls.len(),
            reason: String::new(),
        });
    }
    Ok(Available {
        pack_name: m.pack_name(),
        version: m.version(),
        installed: state.version(),
        notes: m.notes(),
    })
}

/// One file to download.
struct Job<'a> {
    entry: &'a manifest::Entry,
    target: PathBuf,
}

/// Brings the instance at `root` in step with its source. `configured`: the addresses the
/// launcher keeps for it (none: the instance's address files).
pub fn sync(root: &Path, configured: &str, progress: &dyn Fn(Progress)) -> Result<Report, Error> {
    let root = canonical(root)?;
    let urls = addresses(&root, configured);
    if urls.is_empty() {
        return Err(Error::NoSource);
    }
    let _lock = state::lock(&root)?;
    let saved = state::read(&root).map_err(Error::State)?;
    let urls = ordered(&urls, &saved.last_url());
    progress(Progress::Fetching);
    let net = fetch::Net::new();
    let (manifest, manifest_url, offline) = fetch_manifest(&net, &root, &urls)?;
    manifest.validate(&root).map_err(Error::BadManifest)?;
    let base_url = format!("{}/", manifest_url.rsplit_once('/').map_or("", |(b, _)| b));

    let (mut journal, carried) =
        state::Journal::open(&root, &manifest.pack_id()).map_err(Error::State)?;
    let mut previous = saved.files.clone();
    let mut spelled = saved.spelled.clone();
    for (rel, sha1) in carried {
        previous.insert(rel.to_lowercase(), sha1);
        spelled.insert(rel.to_lowercase(), rel);
    }
    let initial = previous.is_empty();
    let mut verified = saved.verified.clone();

    let preserve = manifest.flag("preservePlayerCustomizations", true);
    let keep_changes = manifest.strings("preserveLocalChangeGlobs");
    let keep_deletions = manifest.strings("preserveLocalDeletionGlobs");
    let force_sync = manifest.strings("forceSyncGlobs");
    let excluded = manifest.platform_excludes();
    let stamp = format!(
        "{}-rkl{:x}",
        chrono::Local::now().format("%Y%m%d-%H%M%S-%6f"),
        std::process::id()
    );
    let backups = root.join(".portable-sync-backups").join(&stamp);
    let mut backed_up = false;
    let mut backup = |path: &Path, rel: &str| -> Result<(), Error> {
        if !path.is_file() {
            return Ok(());
        }
        let dest = join_safe(&backups, rel).map_err(Error::UnsafePath)?;
        if dest.exists() {
            return Ok(());
        }
        let io = |e: std::io::Error| Error::Io(rel.to_owned(), e.to_string());
        std::fs::create_dir_all(dest.parent().expect("a file's folder")).map_err(io)?;
        std::fs::copy(path, &dest).map_err(io)?;
        backed_up = true;
        Ok(())
    };

    let mut report = Report {
        pack_name: manifest.pack_name(),
        version: manifest.version(),
        previous_version: saved.version(),
        offline,
        ..Report::default()
    };
    progress(Progress::Checking);
    let mut jobs = Vec::new();
    for entry in &manifest.files {
        let rel = entry.path.as_str();
        let key = rel.to_lowercase();
        if glob_match(rel, &excluded) {
            continue;
        }
        let target = join_safe(&root, rel).map_err(Error::UnsafePath)?;
        let exists = target.is_file();
        let size_fits = || {
            entry
                .size
                .is_none_or(|s| std::fs::metadata(&target).is_ok_and(|m| m.len() == s))
        };
        if exists && size_fits() && state::still_proves(verified.get(&key), &target, &entry.sha1) {
            report.skipped += 1;
            continue;
        }
        let current = if exists {
            sha1_file(&target).map_err(|e| Error::Io(rel.to_owned(), e.to_string()))?
        } else {
            String::new()
        };
        if current == entry.sha1 {
            verified.insert(key, state::record(&target, &entry.sha1));
            report.skipped += 1;
            continue;
        }
        let was = previous.get(&key).cloned();
        let forced = glob_match(rel, &force_sync);
        if !exists && was.is_some() && preserve && !forced && glob_match(rel, &keep_deletions) {
            report.preserved += 1;
            continue;
        }
        if exists && preserve && !forced && glob_match(rel, &keep_changes) {
            match &was {
                Some(old) if *old == current => {}
                _ => {
                    if was.as_ref().is_some_and(|old| *old != entry.sha1) {
                        report.conflicts.push(rel.to_owned());
                    }
                    report.preserved += 1;
                    continue;
                }
            }
        }
        jobs.push(Job { entry, target });
    }

    let total = jobs.len();
    for (i, job) in jobs.iter().enumerate() {
        let rel = job.entry.path.as_str();
        progress(Progress::Downloading {
            done: i,
            total,
            path: rel.to_owned(),
        });
        let io = |e: std::io::Error| Error::Io(rel.to_owned(), e.to_string());
        let folder = job.target.parent().expect("a file's folder");
        std::fs::create_dir_all(folder).map_err(io)?;
        let part = folder.join(format!(".portable-part-{}-rkl.tmp", job.entry.sha1));
        get(&net, &root, &base_url, job.entry, &part)?;
        journal.record(rel, &job.entry.sha1).map_err(Error::State)?;
        backup(&job.target, rel)?;
        if let Err(e) = std::fs::rename(&part, &job.target) {
            let _ = std::fs::remove_file(&part);
            return Err(io(e));
        }
        verified.insert(
            rel.to_lowercase(),
            state::record(&job.target, &job.entry.sha1),
        );
        report.downloaded += 1;
    }

    // The pack's files it no longer lists: removed (backed up) unless the player changed them,
    // or keeps them by the pack's rules. An old mod the player never touched goes even then, so
    // two versions of one mod never load together.
    let listed: HashSet<String> = manifest
        .files
        .iter()
        .map(|f| f.path.to_lowercase())
        .collect();
    for (key, old) in &previous {
        if listed.contains(key) {
            continue;
        }
        let rel = spelled.get(key).cloned().unwrap_or_else(|| key.clone());
        let Ok(target) = join_safe(&root, &rel) else {
            continue;
        };
        if !target.is_file() {
            continue;
        }
        let kept = preserve && glob_match(&rel, &keep_deletions);
        if (kept && !rel.to_lowercase().starts_with("mods/"))
            || sha1_file(&target).ok().as_ref() != Some(old)
        {
            report.preserved += 1;
            continue;
        }
        backup(&target, &rel)?;
        std::fs::remove_file(&target).map_err(|e| Error::Io(rel.clone(), e.to_string()))?;
        report.removed += 1;
    }

    // What this system leaves out, wherever it lies in the instance.
    if !excluded.is_empty() {
        for (path, rel) in matching_files(&root, &excluded) {
            backup(&path, &rel)?;
            std::fs::remove_file(&path).map_err(|e| Error::Io(rel.clone(), e.to_string()))?;
            report.removed += 1;
        }
    }
    for dir in manifest.additive_dirs() {
        if let Ok(path) = join_safe(&root, &dir) {
            let _ = std::fs::create_dir_all(path);
        }
    }

    verified.retain(|k, _| listed.contains(k));
    let out = json!({
        "format": 3,
        "packId": manifest.pack_id(),
        "packName": manifest.pack_name(),
        "version": manifest.version(),
        "manifestUrl": manifest_url,
        "lastManifestUrl": manifest_url,
        "skipOfficial": false,
        "syncedAt": chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
        "files": manifest.raw.get("files").cloned().unwrap_or(Value::Array(Vec::new())),
        "verified": Value::Object(verified),
    });
    state::save(&root, &out).map_err(Error::State)?;
    journal.finish();

    let changed = report.downloaded + report.removed > 0 || initial;
    if changed || report.version != report.previous_version {
        report.notes = manifest.notes();
    }
    report.backups = backed_up.then_some(backups);
    Ok(report)
}

/// Gets `entry` into `part`: from the pack's staging folder (pre-downloaded while playing), an
/// official copy, then the pack's server.
fn get(
    net: &fetch::Net,
    root: &Path,
    base_url: &str,
    entry: &manifest::Entry,
    part: &Path,
) -> Result<(), Error> {
    if let Ok(staged) = join_safe(root, &format!(".portable-staging/{}", entry.path)) {
        if staged.is_file()
            && sha1_file(&staged).ok().as_deref() == Some(entry.sha1.as_str())
            && std::fs::copy(&staged, part).is_ok()
            && sha1_file(part).ok().as_deref() == Some(entry.sha1.as_str())
        {
            return Ok(());
        }
    }
    let mut reason = String::new();
    for url in &entry.official {
        match net.download(url, true, part, &entry.sha1, entry.size) {
            Ok(()) => return Ok(()),
            Err(e) => reason = e,
        }
    }
    let remote = entry.remote.as_deref().unwrap_or(&entry.path);
    match net.download(
        &fetch::url_for(base_url, remote),
        false,
        part,
        &entry.sha1,
        entry.size,
    ) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(part);
            if !reason.is_empty() {
                reason.push_str("; ");
            }
            reason.push_str(&e);
            Err(Error::Download {
                path: entry.path.clone(),
                reason,
            })
        }
    }
}

/// The files under `root` matching `globs`, with their relative paths; the updater's own
/// folders and links are not walked into.
fn matching_files(root: &Path, globs: &[String]) -> Vec<(PathBuf, String)> {
    let mut found: HashMap<String, (PathBuf, String)> = HashMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if !name.starts_with(".portable-") && !name.starts_with("_disabled_") {
                    stack.push(path);
                }
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if glob_match(&rel, globs) {
                found.insert(rel.to_lowercase(), (path, rel));
            }
        }
    }
    let mut out: Vec<_> = found.into_values().collect();
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

#[cfg(test)]
mod tests;
