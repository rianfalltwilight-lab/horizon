//! Keeps a Horizon instance in step with a pack published as a `server-manifest.json` (format 2,
//! the SCEX player updater's), before each start and ahead of it while the game runs. It keeps
//! the updater's file names for its state, backups and staging, so an instance a script once
//! kept moves over without downloading everything again.
//!
//! A sync fetches the manifest (the instance's addresses, the last good one first; the pack's own
//! copy when none answers) and installs what changed: a copy already elsewhere in the instance
//! first, then official hosts, then the pack's servers (its mirrors, fastest first), several
//! downloads at once, each resumable and checked against its SHA-1, moved into place whole with
//! the file it replaces backed up. It keeps what the player changed or deleted where the pack
//! asks to; removes the pack's own files it dropped (unless the player changed them), its retired
//! mods, what it deletes by name and what this system leaves out; then sets the pack's options
//! and server, and the updater's cleanups (docs/rekindle-pack-sync.md).
pub mod fetch;
pub mod manifest;
pub mod options;
pub mod paths;
pub mod servers;
pub mod sign;
pub mod state;
pub mod tidy;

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

/// Where files downloaded ahead of the next sync wait (`prefetch`), as in the updater.
const STAGING: &str = ".portable-staging";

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
    /// The manifest isn't signed by a key this instance trusts ([`sign`]): the address that
    /// answered with it. Nothing was changed.
    Signature(String),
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
            Error::Signature(url) => write!(f, "{url}: not signed by a trusted key"),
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
    /// Files taken from elsewhere in the instance instead of downloaded.
    pub adopted: usize,
    /// Option lines the pack set (`playerOptions`).
    pub options: usize,
    /// Mods moved to `_disabled_mod_duplicates` as duplicates of the pack's.
    pub set_aside: usize,
    /// The pack's server address, when the server list couldn't be changed: the player adds it.
    pub add_server: Option<String>,
}

/// What a source offers, without changing anything.
#[derive(Debug, Clone)]
pub struct Available {
    pub pack_name: String,
    pub version: String,
    /// The version the instance last synced, if any.
    pub installed: String,
    pub notes: Vec<String>,
    /// The Minecraft version the pack plays (`minecraftVersion`), "" when it doesn't say.
    pub minecraft: String,
    /// Its mod loader (`loader`: type and version), if any.
    pub loader: Option<(String, String)>,
    /// Files the player changed that the pack changed too: kept, until [`sync_taking`] takes
    /// the pack's.
    pub conflicts: Vec<String>,
    /// The keys that signed the manifest ([`sign`]); empty: unsigned.
    pub signed_by: Vec<String>,
}

impl Available {
    fn of(m: &Manifest, installed: String) -> Self {
        let loader = &m.raw["loader"];
        let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_owned();
        Self {
            pack_name: m.pack_name(),
            version: m.version(),
            installed,
            notes: m.notes(),
            minecraft: text(&m.raw["minecraftVersion"]),
            loader: Some((text(&loader["type"]), text(&loader["version"])))
                .filter(|(kind, _)| !kind.is_empty()),
            conflicts: Vec::new(),
            signed_by: Vec::new(),
        }
    }
}

/// What the source at `addresses` (one or more lines) offers, for a new instance to follow it.
/// `keys`: the ones a link carried, of which one must have signed it; none: whatever signed it
/// (`signed_by`) is what the new instance trusts ([`sign::trust`]).
pub fn look(addresses: &str, keys: &[String]) -> Result<Available, Error> {
    let urls = ordered(&lines(addresses), "");
    if urls.is_empty() {
        return Err(Error::NoSource);
    }
    let keys: Vec<String> = keys.iter().filter_map(|k| sign::normalize_key(k)).collect();
    let net = fetch::Net::new();
    let mut last = String::new();
    let mut refused = None;
    for url in &urls {
        match net
            .manifest(url)
            .and_then(|b| Manifest::parse(&b).map(|m| (m, b)))
        {
            Ok((m, bytes)) => match signed(&net, url, &bytes, &keys) {
                Some(signers) => {
                    let mut offer = Available::of(&m, String::new());
                    offer.signed_by = signers;
                    return Ok(offer);
                }
                None => refused = Some(fetch::mask(url)),
            },
            Err(e) => last = format!("{}: {e}", fetch::mask(url)),
        }
    }
    if let Some(url) = refused {
        return Err(Error::Signature(url));
    }
    Err(Error::Unreachable {
        tried: urls.len(),
        reason: last,
    })
}

/// The signers of the manifest `bytes` from `url` when it may be used against `trusted` (none:
/// unsigned); None when refused.
fn signed(net: &fetch::Net, url: &str, bytes: &[u8], trusted: &[String]) -> Option<Vec<String>> {
    let signers = match net.signature(url, bytes) {
        Ok(Some(file)) => sign::signers(bytes, &file),
        _ => Vec::new(),
    };
    match sign::judge(trusted, signers) {
        sign::Verdict::Unsigned => Some(Vec::new()),
        sign::Verdict::New(keys) | sign::Verdict::Trusted(keys) => Some(keys),
        sign::Verdict::Refused => None,
    }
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
///
/// The manifest must be signed by a key the instance trusts, when it trusts any ([`sign`]); the
/// first signed one teaches it its keys. Its signers come last.
fn fetch_manifest(
    net: &fetch::Net,
    root: &Path,
    urls: &[String],
) -> Result<(Manifest, String, bool, Vec<String>), Error> {
    let mut last = String::new();
    let trusted = sign::trusted(root);
    let mut refused = None;
    for url in urls {
        match net
            .manifest(url)
            .and_then(|b| Manifest::parse(&b).map(|m| (m, b)))
        {
            Ok((m, bytes)) => match signed(net, url, &bytes, &trusted) {
                Some(signers) => {
                    if !signers.is_empty() {
                        let _ = sign::trust(root, &signers);
                    }
                    return Ok((m, url.clone(), false, signers));
                }
                None => refused = Some(fetch::mask(url)),
            },
            Err(e) => last = format!("{}: {e}", fetch::mask(url)),
        }
    }
    // A manifest that came signed wrong is said so, not taken for being offline.
    if let Some(url) = refused {
        return Err(Error::Signature(url));
    }
    if let Some(m) = std::fs::read(root.join("server-manifest.json"))
        .ok()
        .and_then(|b| Manifest::parse(&b).ok())
    {
        return Ok((m, urls[0].clone(), true, Vec::new()));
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
    let (m, _, offline, signers) = fetch_manifest(&fetch::Net::new(), &root, &urls)?;
    if offline {
        return Err(Error::Unreachable {
            tried: urls.len(),
            reason: String::new(),
        });
    }
    let mut offer = Available::of(&m, state.version());
    offer.conflicts = conflicts(&root, &m, &state);
    offer.signed_by = signers;
    Ok(offer)
}

/// The files the player changed that `m` changes too, kept by its rules.
fn conflicts(root: &Path, m: &Manifest, state: &state::State) -> Vec<String> {
    if !m.flag("preservePlayerCustomizations", true) {
        return Vec::new();
    }
    let keep = m.strings("preserveLocalChangeGlobs");
    let force = m.strings("forceSyncGlobs");
    let excluded = m.platform_excludes();
    let mut out = Vec::new();
    for entry in &m.files {
        let rel = entry.path.as_str();
        if !glob_match(rel, &keep) || glob_match(rel, &force) || glob_match(rel, &excluded) {
            continue;
        }
        let Some(was) = state.files.get(&rel.to_lowercase()) else {
            continue;
        };
        let Ok(target) = join_safe(root, rel) else {
            continue;
        };
        if *was == entry.sha1 || !target.is_file() {
            continue;
        }
        if sha1_file(&target).is_ok_and(|now| now != *was && now != entry.sha1) {
            out.push(rel.to_owned());
        }
    }
    out
}

/// One file to download.
struct Job<'a> {
    entry: &'a manifest::Entry,
    target: PathBuf,
}

/// A server of the pack's files: its manifest's folder, and where each file lies under it.
struct Source {
    base: String,
    remote: HashMap<String, String>,
}

fn base_of(url: &str) -> String {
    format!("{}/", url.rsplit_once('/').map_or("", |(b, _)| b))
}

/// The pack's servers, fastest first: the one the manifest came from and its mirrors
/// (`mirrorManifestUrls`, at most three), each mirror used only when its manifest is the same
/// release with the same files. A mirror is only a source of bytes, never of rules.
fn sources(net: &fetch::Net, manifest: &Manifest, manifest_url: &str) -> Vec<Source> {
    let own = |m: &Manifest| -> HashMap<String, String> {
        m.files
            .iter()
            .map(|f| {
                (
                    f.path.clone(),
                    f.remote.clone().unwrap_or_else(|| f.path.clone()),
                )
            })
            .collect()
    };
    let primary = Source {
        base: base_of(manifest_url),
        remote: own(manifest),
    };
    let mirrors: Vec<String> = manifest
        .strings("mirrorManifestUrls")
        .into_iter()
        .filter(|u| {
            (u.starts_with("https://") || u.starts_with("http://"))
                && !u.eq_ignore_ascii_case(manifest_url)
        })
        .take(3)
        .collect();
    if mirrors.is_empty() {
        return vec![primary];
    }
    let reference: HashMap<&str, (&str, Option<u64>)> = manifest
        .files
        .iter()
        .map(|f| (f.path.as_str(), (f.sha1.as_str(), f.size)))
        .collect();
    let same_release = |m: &Manifest| {
        m.pack_id() == manifest.pack_id()
            && m.version() == manifest.version()
            && m.files.len() == reference.len()
            && m.files.iter().all(|f| {
                reference.get(f.path.as_str()) == Some(&(f.sha1.as_str(), f.size))
                    && f.remote.as_deref().is_none_or(|r| {
                        r == f.path
                            || r.strip_prefix("blobs/").is_some_and(|h| {
                                h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
                            })
                    })
            })
    };
    let mut found = vec![primary];
    for url in mirrors {
        if let Ok(m) = net.manifest(&url).and_then(|b| Manifest::parse(&b)) {
            if same_release(&m) {
                found.push(Source {
                    base: base_of(&url),
                    remote: own(&m),
                });
            }
        }
    }
    // The largest file's first 128 KiB from each says which is fastest here.
    if let Some(sample) = manifest.files.iter().max_by_key(|f| f.size.unwrap_or(0)) {
        let mut scored: Vec<(f64, Source)> = found
            .into_iter()
            .map(|s| {
                let url = fetch::url_for(&s.base, &s.remote[&sample.path]);
                (net.sample(&url), s)
            })
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        found = scored.into_iter().map(|(_, s)| s).collect();
    }
    found
}

/// The pack's mods it once released (`cleanup.retiredOfficialMods`), by path: removed where the
/// instance still has one of them byte for byte, even with no record of installing it.
fn retired_mods(manifest: &Manifest) -> Result<HashMap<String, Vec<(u64, String)>>, Error> {
    let mut out: HashMap<String, Vec<(u64, String)>> = HashMap::new();
    let Some(rows) = manifest.raw["cleanup"]["retiredOfficialMods"].as_array() else {
        return Ok(out);
    };
    let listed: HashSet<String> = manifest
        .files
        .iter()
        .map(|f| f.path.to_lowercase())
        .collect();
    for row in rows {
        let rel = row["path"].as_str().unwrap_or_default();
        let sha1 = row["sha1"].as_str().unwrap_or_default();
        let size = row["size"].as_u64().filter(|&s| s >= 1);
        let lower = rel.to_lowercase();
        let name = lower.strip_prefix("mods/").unwrap_or_default();
        let path_ok = name.len() > 4
            && name.ends_with(".jar")
            && !name.contains(['/', '\\'])
            && paths::safe_rel(rel).is_ok_and(|r| r == rel);
        let Some(size) = size.filter(|_| path_ok) else {
            return Err(Error::BadManifest(format!(
                "retired mod {rel:?} is invalid"
            )));
        };
        if sha1.len() != 40 || !sha1.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::BadManifest(format!(
                "retired mod {rel:?} is invalid"
            )));
        }
        if !listed.contains(&lower) {
            out.entry(rel.to_owned())
                .or_default()
                .push((size, sha1.to_lowercase()));
        }
    }
    Ok(out)
}

/// The folders where a file the pack lists may already lie under another name.
const ADOPT_DIRS: [&str; 8] = [
    "mods",
    "config",
    "defaultconfigs",
    "kubejs",
    "scripts",
    "resourcepacks",
    "shaderpacks",
    "data",
];

/// The instance's files in `ADOPT_DIRS` by SHA-1, only those of a size in `sizes` (when known).
fn hash_index(root: &Path, sizes: Option<&HashSet<u64>>) -> HashMap<String, Vec<PathBuf>> {
    let mut out: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for dir in ADOPT_DIRS {
        let mut stack = vec![root.join(dir)];
        while let Some(folder) = stack.pop() {
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_symlink() || entry.file_name() == ".connector" {
                    continue;
                }
                if kind.is_dir() {
                    stack.push(path);
                    continue;
                }
                let fits =
                    sizes.is_none_or(|s| entry.metadata().is_ok_and(|m| s.contains(&m.len())));
                if fits {
                    if let Ok(h) = sha1_file(&path) {
                        out.entry(h).or_default().push(path);
                    }
                }
            }
        }
    }
    out
}

/// A file in `index` with SHA-1 `sha1` to stand for `target`: a spare copy to move (`true`),
/// else one the pack needs where it is, to copy.
fn adopt_source(
    index: &mut HashMap<String, Vec<PathBuf>>,
    sha1: &str,
    target: &Path,
    targets: &HashSet<String>,
) -> Option<(PathBuf, bool)> {
    let paths = index.get_mut(sha1)?;
    paths.retain(|p| p.is_file());
    let key = |p: &Path| p.to_string_lossy().to_lowercase();
    let target = key(target);
    let mut twin = None;
    for (i, p) in paths.iter().enumerate() {
        let k = key(p);
        if k == target {
            continue;
        }
        if !targets.contains(&k) {
            return Some((paths.remove(i), true));
        }
        twin.get_or_insert_with(|| p.clone());
    }
    twin.map(|p| (p, false))
}

/// The files `patterns` name (exact paths, or globs over the instance), never the updater's own
/// backups and set-aside folders.
fn cleanup_candidates(root: &Path, patterns: &[String]) -> Vec<(PathBuf, String)> {
    let protected = |rel: &str| {
        let rel = rel.replace('\\', "/");
        let first = rel.split('/').next().unwrap_or_default();
        rel.contains('/') && (first == ".portable-sync-backups" || first.starts_with("_disabled_"))
    };
    let mut wild = Vec::new();
    let mut out = Vec::new();
    for pattern in patterns {
        let Ok(pattern) = paths::safe_rel(pattern) else {
            continue;
        };
        if protected(&pattern) {
            continue;
        }
        if pattern.contains(['*', '?']) {
            wild.push(pattern);
        } else if let Ok(path) = join_safe(root, &pattern) {
            if path.is_file() {
                out.push((path, pattern));
            }
        }
    }
    if !wild.is_empty() {
        out.extend(matching_files(root, &wild));
    }
    let mut seen = HashSet::new();
    out.retain(|(_, rel)| seen.insert(rel.to_lowercase()));
    out
}

/// Brings the instance at `root` in step with its source. `configured`: the addresses the
/// launcher keeps for it (none: the instance's address files).
pub fn sync(root: &Path, configured: &str, progress: &dyn Fn(Progress)) -> Result<Report, Error> {
    sync_taking(root, configured, &[], progress)
}

/// [`sync`], taking the pack's copy of each of `take` though the player changed it (their copy
/// is backed up first): how a player settles a conflict.
pub fn sync_taking(
    root: &Path,
    configured: &str,
    take: &[String],
    progress: &dyn Fn(Progress),
) -> Result<Report, Error> {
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
    let (manifest, manifest_url, offline, _) = fetch_manifest(&net, &root, &urls)?;
    manifest.validate(&root).map_err(Error::BadManifest)?;
    let retired = retired_mods(&manifest)?;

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
    let adopt = manifest.flag("adoptExistingFiles", true);
    let keep_changes = manifest.strings("preserveLocalChangeGlobs");
    let keep_deletions = manifest.strings("preserveLocalDeletionGlobs");
    let force_sync = manifest.strings("forceSyncGlobs");
    let excluded = manifest.platform_excludes();
    let cleanup = |key: &str| manifest.raw["cleanup"][key].as_bool().unwrap_or(true);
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
    let force_deleted = cleanup_candidates(&root, &manifest.strings("forceDeleteGlobs"));
    if cleanup("removeConnectorCache") {
        tidy::connector_cache(&root);
    }
    if cleanup("disableLauncherRepairIndex") {
        tidy::repair_index(&root);
    }

    // Adopting: a missing file the instance holds elsewhere, byte for byte, is taken from there
    // instead of downloaded. The index is built once, and only when a file is missing.
    let targets: HashSet<String> = manifest
        .files
        .iter()
        .filter_map(|f| join_safe(&root, &f.path).ok())
        .map(|p| p.to_string_lossy().to_lowercase())
        .collect();
    let mut index: Option<HashMap<String, Vec<PathBuf>>> = None;
    let missing_sizes = || -> Option<HashSet<u64>> {
        manifest
            .files
            .iter()
            .filter(|f| !glob_match(&f.path, &excluded))
            .filter(|f| !join_safe(&root, &f.path).is_ok_and(|p| p.is_file()))
            .map(|f| f.size)
            .collect()
    };

    let mut preserved_deletions: HashSet<String> = HashSet::new();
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
        let forced =
            glob_match(rel, &force_sync) || take.iter().any(|t| t.eq_ignore_ascii_case(rel));
        if !exists && was.is_some() && preserve && !forced && glob_match(rel, &keep_deletions) {
            preserved_deletions.insert(key);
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
        if !exists && adopt {
            let index = index.get_or_insert_with(|| hash_index(&root, missing_sizes().as_ref()));
            if let Some((from, spare)) = adopt_source(index, &entry.sha1, &target, &targets) {
                let io = |e: std::io::Error| Error::Io(rel.to_owned(), e.to_string());
                std::fs::create_dir_all(target.parent().expect("a file's folder")).map_err(io)?;
                journal.record(rel, &entry.sha1).map_err(Error::State)?;
                if spare {
                    let from_rel = from
                        .strip_prefix(&root)
                        .map(|r| r.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_default();
                    backup(&from, &from_rel)?;
                    std::fs::rename(&from, &target).map_err(io)?;
                } else {
                    std::fs::copy(&from, &target).map_err(io)?;
                }
                if sha1_file(&target).is_ok_and(|h| h == entry.sha1) {
                    verified.insert(key, state::record(&target, &entry.sha1));
                    report.adopted += 1;
                    continue;
                }
            }
        }
        jobs.push(Job { entry, target });
    }

    // Downloads run side by side (`downloadWorkers`, 1 to 8); each file is installed here, one
    // at a time, as it arrives whole. One that fails doesn't stop the others.
    let total = jobs.len();
    let workers = manifest.raw["downloadWorkers"]
        .as_u64()
        .unwrap_or(4)
        .clamp(1, 8)
        .min(total.max(1) as u64) as usize;
    let servers = std::sync::OnceLock::new();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut failure: Option<Error> = None;
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..workers {
            let tx = tx.clone();
            let (net, root, jobs, servers, next) = (&net, &root, &jobs, &servers, &next);
            let manifest_url = manifest_url.as_str();
            let manifest = &manifest;
            scope.spawn(move || loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(job) = jobs.get(i) else {
                    break;
                };
                let found = || sources(net, manifest, manifest_url);
                let got = get(net, root, &|| servers.get_or_init(found), job);
                if tx.send((i, got)).is_err() {
                    break;
                }
            });
        }
        drop(tx);
        for (done, (i, got)) in rx.into_iter().enumerate() {
            let job = &jobs[i];
            let rel = job.entry.path.as_str();
            progress(Progress::Downloading {
                done,
                total,
                path: rel.to_owned(),
            });
            let installed = got.and_then(|part| {
                let io = |e: std::io::Error| Error::Io(rel.to_owned(), e.to_string());
                journal.record(rel, &job.entry.sha1).map_err(Error::State)?;
                backup(&job.target, rel)?;
                std::fs::rename(&part, &job.target).map_err(io)
            });
            match installed {
                Ok(()) => {
                    verified.insert(
                        rel.to_lowercase(),
                        state::record(&job.target, &job.entry.sha1),
                    );
                    report.downloaded += 1;
                }
                Err(e) => {
                    failure.get_or_insert(e);
                }
            }
        }
    });
    if let Some(e) = failure {
        // Offline, a file that can't be fetched waits for the source; the game starts with what
        // is there, and no state is written that would take it for a player's deletion.
        return Err(match e {
            Error::Download { reason, .. } if offline => Error::Unreachable {
                tried: urls.len(),
                reason,
            },
            e => e,
        });
    }

    // Retired mods the instance still has byte for byte count as the pack's own, so the removal
    // below takes them like any file the pack dropped.
    for (rel, identities) in &retired {
        let Ok(target) = join_safe(&root, rel) else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(&target) else {
            continue;
        };
        if !meta.is_file() || !identities.iter().any(|(s, _)| *s == meta.len()) {
            continue;
        }
        if let Ok(h) = sha1_file(&target) {
            if identities.contains(&(meta.len(), h.clone())) {
                previous.insert(rel.to_lowercase(), h);
                spelled.insert(rel.to_lowercase(), rel.clone());
            }
        }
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

    // What the pack deletes by name (`forceDeleteGlobs`); its mods were handled above.
    for (path, rel) in force_deleted {
        if !path.is_file() || rel.to_lowercase().starts_with("mods/") {
            continue;
        }
        backup(&path, &rel)?;
        std::fs::remove_file(&path).map_err(|e| Error::Io(rel.clone(), e.to_string()))?;
        report.removed += 1;
    }

    // What this system leaves out, wherever it lies in the instance; a mod only when it is the
    // pack's own, unchanged.
    if !excluded.is_empty() {
        for (path, rel) in matching_files(&root, &excluded) {
            let key = rel.to_lowercase();
            if key.starts_with("mods/") && sha1_file(&path).ok() != previous.get(&key).cloned() {
                continue;
            }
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

    // The player's options and server list: never a reason to stop, as in the updater.
    for rel in options::targets(&manifest.raw) {
        let Ok(rel) = paths::safe_rel(&rel) else {
            continue;
        };
        let Ok(path) = join_safe(&root, &rel) else {
            continue;
        };
        if preserved_deletions.contains(&rel.to_lowercase()) {
            continue;
        }
        let mut save = |p: &Path| backup(p, &rel).map_err(|e| e.to_string());
        report.options += options::apply_defaults(&manifest.raw, &path, &mut save).unwrap_or(0);
        if options::require_packs(&manifest.raw, &root, &path, &mut save).unwrap_or(false) {
            report.options += 1;
        }
    }
    if let Err(address) = server_list(&manifest, &root, &preserved_deletions, initial, &mut backup)
    {
        report.add_server = Some(address);
    }

    if cleanup("removeConnectorCache") {
        tidy::connector_cache(&root);
    }
    if cleanup("disableDuplicateMods") {
        let managed: Vec<(String, String)> = manifest
            .files
            .iter()
            .filter(|f| f.path.starts_with("mods/") && f.path.ends_with(".jar"))
            .map(|f| (f.path.to_lowercase(), f.sha1.clone()))
            .collect();
        let paths: HashSet<&str> = managed.iter().map(|(p, _)| p.as_str()).collect();
        let extras = std::fs::read_dir(root.join("mods"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let name = e.file_name().to_string_lossy().to_lowercase();
                name.ends_with(".jar") && !paths.contains(format!("mods/{name}").as_str())
            });
        if extras || report.downloaded + report.adopted + report.removed > 0 || initial {
            report.set_aside = tidy::duplicate_mods(&root, &managed);
        }
    }
    if cleanup("disableLauncherRepairIndex") {
        tidy::repair_index(&root);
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
    // What was downloaded ahead (`prefetch`) is installed now, or no longer wanted.
    let _ = std::fs::remove_dir_all(root.join(STAGING));

    let changed = report.downloaded + report.removed + report.adopted > 0 || initial;
    if changed || report.version != report.previous_version {
        report.notes = manifest.notes();
    }
    report.backups = backed_up.then_some(backups);
    Ok(report)
}

/// The pack's server in the instance's list (`serverList`). Err: the address, when the list
/// couldn't be changed and the player should add it in the game.
fn server_list(
    manifest: &Manifest,
    root: &Path,
    preserved_deletions: &HashSet<String>,
    initial: bool,
    backup: &mut dyn FnMut(&Path, &str) -> Result<(), Error>,
) -> Result<(), String> {
    let config = &manifest.raw["serverList"];
    if config["enabled"].as_bool() != Some(true) {
        return Ok(());
    }
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let Some(address) = text(&config["address"]).or_else(|| text(&manifest.raw["serverAddress"]))
    else {
        return Ok(());
    };
    let name = text(&config["name"])
        .or_else(|| text(&manifest.raw["serverName"]))
        .unwrap_or_else(|| "Minecraft Server".into());
    let target = text(&config["target"]).unwrap_or_else(|| "servers.dat".into());
    let fail = |_| address.clone();
    let rel = paths::safe_rel(&target).map_err(fail)?;
    if preserved_deletions.contains(&rel.to_lowercase()) {
        return Ok(());
    }
    let path = join_safe(root, &rel).map_err(fail)?;
    let after = if config["mergePreferred"].as_bool() == Some(true) {
        let before = std::fs::read(&path).ok();
        let after = servers::merge_preferred(before.as_deref(), &name, &address).map_err(fail)?;
        if before.as_ref() == Some(&after) {
            return Ok(());
        }
        after
    } else {
        if config["writeIfMissingOnly"].as_bool() != Some(false) && (path.is_file() || !initial) {
            return Ok(());
        }
        servers::fresh(&name, &address)
    };
    backup(&path, &rel).map_err(|_| address.clone())?;
    let fresh = path.with_file_name(format!(
        "{}.sync-new",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    std::fs::write(&fresh, after)
        .and_then(|()| std::fs::rename(&fresh, &path))
        .map_err(|_| address.clone())
}

/// Gets `job`'s file whole into its part file: from the pack's staging folder (pre-downloaded
/// while playing), an official copy, then the pack's servers.
fn get<'s>(
    net: &fetch::Net,
    root: &Path,
    servers: &dyn Fn() -> &'s Vec<Source>,
    job: &Job,
) -> Result<PathBuf, Error> {
    let entry = job.entry;
    let io = |e: String| Error::Io(entry.path.clone(), e);
    std::fs::create_dir_all(job.target.parent().expect("a file's folder"))
        .map_err(|e| io(e.to_string()))?;
    fetch::clear_old_parts(&job.target, &entry.sha1);
    let part = fetch::part_path(&job.target, &entry.sha1);
    if let Ok(staged) = join_safe(root, &format!("{STAGING}/{}", entry.path)) {
        if staged.is_file()
            && sha1_file(&staged).ok().as_deref() == Some(entry.sha1.as_str())
            && std::fs::copy(&staged, &part).is_ok()
            && sha1_file(&part).ok().as_deref() == Some(entry.sha1.as_str())
        {
            return Ok(part);
        }
    }
    let mut reasons = Vec::new();
    let mut attempt = |url: &str, official: bool, how: fetch::Try| match net.download(
        url,
        official,
        &part,
        &entry.sha1,
        entry.size,
        how,
    ) {
        Ok(()) => Ok(true),
        Err(fetch::Failure::Local(e)) => Err(io(e)),
        Err(fetch::Failure::Net(e)) => {
            reasons.push(e);
            Ok(false)
        }
    };
    for url in &entry.official {
        if attempt(url, true, fetch::Try::OFFICIAL)? {
            return Ok(part);
        }
    }
    let servers = servers();
    let how = if servers.len() > 1 {
        fetch::Try::MIRROR
    } else {
        fetch::Try::HOME
    };
    for server in servers {
        let remote = server.remote.get(&entry.path).unwrap_or(&entry.path);
        if attempt(&fetch::url_for(&server.base, remote), false, how)? {
            return Ok(part);
        }
    }
    Err(Error::Download {
        path: entry.path.clone(),
        reason: reasons.join("; "),
    })
}

/// What [`prefetch`] got ready.
#[derive(Debug, Clone, Default)]
pub struct Prefetched {
    pub pack_name: String,
    pub version: String,
    /// Files now waiting in the staging folder for the next sync.
    pub files: usize,
}

/// Downloads, while the game runs, what the next sync would: into the staging folder, never
/// over the instance's files, so the next start installs them at once. Two downloads at a time,
/// to leave the game its bandwidth. Nothing to do (or another sync running) is Ok with 0 files.
pub fn prefetch(root: &Path, configured: &str) -> Result<Prefetched, Error> {
    let root = canonical(root)?;
    let urls = addresses(&root, configured);
    if urls.is_empty() {
        return Err(Error::NoSource);
    }
    let _lock = match state::lock(&root) {
        Ok(lock) => lock,
        Err(Error::Busy) => return Ok(Prefetched::default()),
        Err(e) => return Err(e),
    };
    let saved = state::read(&root).map_err(Error::State)?;
    let urls = ordered(&urls, &saved.last_url());
    let net = fetch::Net::new();
    let (manifest, manifest_url, offline, _) = fetch_manifest(&net, &root, &urls)?;
    let mut done = Prefetched {
        pack_name: manifest.pack_name(),
        version: manifest.version(),
        files: 0,
    };
    if offline || manifest.version() == saved.version() {
        return Ok(done);
    }
    manifest.validate(&root).map_err(Error::BadManifest)?;
    let preserve = manifest.flag("preservePlayerCustomizations", true);
    let keep_changes = manifest.strings("preserveLocalChangeGlobs");
    let keep_deletions = manifest.strings("preserveLocalDeletionGlobs");
    let force_sync = manifest.strings("forceSyncGlobs");
    let excluded = manifest.platform_excludes();
    let mut jobs = Vec::new();
    for entry in &manifest.files {
        let rel = entry.path.as_str();
        let key = rel.to_lowercase();
        if glob_match(rel, &excluded) {
            continue;
        }
        let target = join_safe(&root, rel).map_err(Error::UnsafePath)?;
        let staged = join_safe(&root, &format!("{STAGING}/{rel}")).map_err(Error::UnsafePath)?;
        let exists = target.is_file();
        if exists && state::still_proves(saved.verified.get(&key), &target, &entry.sha1) {
            continue;
        }
        let kept = preserve && !glob_match(rel, &force_sync);
        let was = saved.files.get(&key);
        if !exists && was.is_some() && kept && glob_match(rel, &keep_deletions) {
            continue;
        }
        let current = exists.then(|| sha1_file(&target).ok()).flatten();
        if current.as_deref() == Some(entry.sha1.as_str())
            || (exists && kept && glob_match(rel, &keep_changes) && current.as_ref() != was)
            || sha1_file(&staged).is_ok_and(|h| h == entry.sha1)
        {
            continue;
        }
        jobs.push(Job {
            entry,
            target: staged,
        });
    }
    let servers = std::sync::OnceLock::new();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let got = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..jobs.len().min(2) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(job) = jobs.get(i) else {
                    break;
                };
                let found = || sources(&net, &manifest, &manifest_url);
                if let Ok(part) = get(&net, &root, &|| servers.get_or_init(found), job) {
                    if std::fs::rename(&part, &job.target).is_ok() {
                        got.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            });
        }
    });
    done.files = got.into_inner();
    Ok(done)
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
