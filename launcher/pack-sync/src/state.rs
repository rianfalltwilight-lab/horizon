//! What the instance keeps between syncs, in the same files the SCEX player updater writes, so
//! either can take over from the other: `.portable-sync-state.json` (and its `.prev` copy), the
//! journal of an unfinished run (`.portable-sync-pending.json`) and the lock
//! (`.portable-sync.lock`).
use crate::paths::{join_safe, rel_key, safe_rel};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

pub const STATE: &str = ".portable-sync-state.json";
const PREVIOUS: &str = ".portable-sync-state.prev.json";
const PENDING: &str = ".portable-sync-pending.json";
const LOCK: &str = ".portable-sync.lock";

/// The last finished sync.
#[derive(Default)]
pub struct State {
    pub raw: Map<String, Value>,
    /// Lower-case path → SHA-1 of the files that sync installed.
    pub files: HashMap<String, String>,
    /// Lower-case path → the path as written (deleting needs its case on a case-sensitive disk).
    pub spelled: HashMap<String, String>,
    /// Lower-case path → the file as last proved: `{sha1, size, mtime}`.
    pub verified: Map<String, Value>,
}

impl State {
    pub fn version(&self) -> String {
        self.str("version")
    }

    pub fn last_url(&self) -> String {
        self.str("lastManifestUrl")
    }

    fn str(&self, key: &str) -> String {
        self.raw
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }
}

/// The state, or the copy kept before the last write when it can't be read; none when there was
/// no sync yet. Both unreadable stops the sync: going on would treat the player's deletions as
/// files to restore.
pub fn read(root: &Path) -> Result<State, String> {
    let path = join_safe(root, STATE)?;
    let previous = join_safe(root, PREVIOUS)?;
    if !path.exists() && !previous.exists() {
        return Ok(State::default());
    }
    [path, previous]
        .iter()
        .find_map(|p| parse(p).ok())
        .ok_or_else(|| "the sync state and its backup can't be read".to_owned())
}

fn parse(path: &Path) -> Result<State, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let raw: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let Value::Object(raw) = raw else {
        return Err("not an object".into());
    };
    let rows = raw
        .get("files")
        .and_then(Value::as_array)
        .ok_or("no files")?;
    let mut state = State::default();
    for row in rows {
        let path = row.get("path").and_then(Value::as_str).ok_or("no path")?;
        let sha1 = row.get("sha1").and_then(Value::as_str).unwrap_or_default();
        if sha1.len() != 40 || !sha1.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("bad hash".into());
        }
        let key = rel_key(path)?;
        state.spelled.insert(key.clone(), safe_rel(path)?);
        state.files.insert(key, sha1.to_ascii_lowercase());
    }
    if let Some(Value::Object(v)) = raw.get("verified") {
        for (k, record) in v {
            if let (Ok(key), Value::Object(_)) = (rel_key(k), record) {
                state.verified.insert(key, record.clone());
            }
        }
    }
    state.raw = raw;
    Ok(state)
}

/// Writes `value` as the state, the one it replaces kept as the `.prev` copy.
pub fn save(root: &Path, value: &Value) -> Result<(), String> {
    let path = join_safe(root, STATE)?;
    let previous = join_safe(root, PREVIOUS)?;
    if path.is_file() {
        if let Ok(old) = parse(&path) {
            atomic_json(&previous, &Value::Object(old.raw))?;
        }
    } else if !previous.exists() {
        atomic_json(&previous, value)?;
    }
    atomic_json(&path, value)
}

/// `value` written beside `path` and moved over it.
pub fn atomic_json(path: &Path, value: &Value) -> Result<(), String> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    std::fs::write(&temporary, text)
        .and_then(|()| std::fs::rename(&temporary, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&temporary);
            format!("{}: {e}", path.display())
        })
}

/// `{sha1, size, mtime}` for the file at `path` holding `sha1`.
pub fn record(path: &Path, sha1: &str) -> Value {
    let meta = std::fs::metadata(path).ok();
    json!({
        "sha1": sha1,
        "size": meta.as_ref().map_or(0, |m| m.len()),
        "mtime": meta.as_ref().map_or(0, mtime),
    })
}

/// Whole seconds since 1970, as Python's `int(st_mtime)`.
fn mtime(m: &std::fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// Whether `record` still proves the file at `path`: same SHA-1, size and modification time.
pub fn still_proves(record: Option<&Value>, path: &Path, sha1: &str) -> bool {
    let (Some(r), Ok(meta)) = (record, std::fs::metadata(path)) else {
        return false;
    };
    r.get("sha1").and_then(Value::as_str) == Some(sha1)
        && r.get("size").and_then(Value::as_u64) == Some(meta.len())
        && r.get("mtime").and_then(Value::as_i64) == Some(mtime(&meta))
}

/// The record of files an unfinished run installed: each is written down before it replaces
/// anything, so a run cut short counts them as the pack's on the next one.
pub struct Journal {
    path: PathBuf,
    data: Value,
}

impl Journal {
    /// The journal for `pack`, with what a cut-short run of the same pack applied (only the files
    /// still holding those bytes).
    pub fn open(root: &Path, pack: &str) -> Result<(Self, Vec<(String, String)>), String> {
        let path = join_safe(root, PENDING)?;
        let mut applied = Map::new();
        let mut carried = Vec::new();
        if path.is_file() {
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let old: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .map_err(|_| "the record of an unfinished update can't be read".to_owned())?;
            if old
                .get("packId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                == pack
            {
                for r in old
                    .get("applied")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flat_map(|m| m.values())
                {
                    let (Some(rel), Some(sha1)) = (
                        r.get("path").and_then(Value::as_str),
                        r.get("sha1").and_then(Value::as_str),
                    ) else {
                        continue;
                    };
                    let rel = safe_rel(rel)?;
                    let file = join_safe(root, &rel)?;
                    if crate::sha1_file(&file).ok().as_deref() == Some(sha1) {
                        applied.insert(rel.to_lowercase(), json!({"path": rel, "sha1": sha1}));
                        carried.push((rel, sha1.to_owned()));
                    }
                }
            }
        }
        let data = json!({"format": 1, "packId": pack, "applied": applied});
        Ok((Self { path, data }, carried))
    }

    pub fn record(&mut self, rel: &str, sha1: &str) -> Result<(), String> {
        self.data["applied"][rel.to_lowercase()] = json!({"path": rel, "sha1": sha1});
        atomic_json(&self.path, &self.data)
    }

    pub fn finish(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The instance's update lock, shared with the updater's scripts (they take the same file).
pub struct Lock(#[allow(dead_code)] File);

pub fn lock(root: &Path) -> Result<Lock, crate::Error> {
    let path = join_safe(root, LOCK).map_err(crate::Error::UnsafePath)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| match e.raw_os_error() {
            // Windows: the scripts hold it open with no sharing.
            Some(32 | 33) => crate::Error::Busy,
            _ => crate::Error::Io(path.display().to_string(), e.to_string()),
        })?;
    match file.try_lock() {
        Ok(()) => Ok(Lock(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(crate::Error::Busy),
        Err(std::fs::TryLockError::Error(e)) => {
            Err(crate::Error::Io(path.display().to_string(), e.to_string()))
        }
    }
}
