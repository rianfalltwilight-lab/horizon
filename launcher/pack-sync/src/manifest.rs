//! `server-manifest.json`, format 2, as the SCEX player updater's publisher writes it. Read
//! loosely (unknown fields kept for the state file) and checked strictly where a wrong value could
//! write outside the instance or install the wrong bytes.
use crate::paths::{glob_match, join_safe, safe_rel};
use serde_json::Value;
use std::path::Path;

/// One file the pack manages.
#[derive(Clone, Debug)]
pub struct Entry {
    /// As the manifest writes it (`/` separated).
    pub path: String,
    /// Lower case, 40 hex digits.
    pub sha1: String,
    pub size: Option<u64>,
    /// Exact-hash copies on official hosts (Modrinth, CurseForge), tried first.
    pub official: Vec<String>,
    /// Where the pack server keeps it when not at `path`: `blobs/<sha256>`.
    pub remote: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Manifest {
    pub raw: Value,
    pub files: Vec<Entry>,
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let text = String::from_utf8_lossy(bytes);
        let raw: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("not JSON: {e}"))?;
        let rows = raw
            .get("files")
            .and_then(Value::as_array)
            .filter(|rows| !rows.is_empty())
            .ok_or("no file list")?;
        let mut files = Vec::with_capacity(rows.len());
        for row in rows {
            let path = row.get("path").and_then(Value::as_str).unwrap_or_default();
            let path = safe_rel(path).map_err(|p| format!("unsafe path {p:?}"))?;
            let sha1 = row.get("sha1").and_then(Value::as_str).unwrap_or_default();
            if sha1.len() != 40 || !sha1.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("bad SHA-1 for {path}"));
            }
            let size = match row.get("size") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_u64().ok_or_else(|| format!("bad size for {path}"))?),
            };
            let mut official: Vec<String> = row
                .get("downloads")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .chain(row.get("url").and_then(Value::as_str))
                .map(|u| u.trim().to_owned())
                .filter(|u| is_official(u))
                .collect();
            let mut seen = std::collections::HashSet::new();
            official.retain(|u| seen.insert(u.to_lowercase()));
            let remote = match row.get("downloadPath").and_then(Value::as_str) {
                Some(r) if r != path => {
                    let blob = r.strip_prefix("blobs/").unwrap_or_default();
                    if blob.len() != 64
                        || !blob.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    {
                        return Err(format!("bad download path for {path}"));
                    }
                    Some(r.to_owned())
                }
                _ => None,
            };
            files.push(Entry {
                path,
                sha1: sha1.to_ascii_lowercase(),
                size,
                official,
                remote,
            });
        }
        Ok(Self { raw, files })
    }

    /// The checks the updater runs before touching anything: every path inside `root` with no
    /// link on the way, no path twice, none both installed and force-deleted.
    pub fn validate(&self, root: &Path) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        let force_delete = self.strings("forceDeleteGlobs");
        for f in &self.files {
            join_safe(root, &f.path).map_err(|p| format!("unsafe path {p:?}"))?;
            if !seen.insert(f.path.to_lowercase()) {
                return Err(format!("{} listed twice", f.path));
            }
            if glob_match(&f.path, &force_delete) {
                return Err(format!("{} is both installed and deleted", f.path));
            }
        }
        Ok(())
    }

    pub fn str(&self, key: &str) -> String {
        self.raw
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    pub fn pack_id(&self) -> String {
        let id = self.str("packId");
        if id.is_empty() {
            self.str("pack")
        } else {
            id
        }
    }

    pub fn pack_name(&self) -> String {
        let name = self.str("packName");
        if name.is_empty() {
            self.str("name")
        } else {
            name
        }
    }

    pub fn version(&self) -> String {
        self.str("version")
    }

    /// A list of strings at `key`; empty when missing.
    pub fn strings(&self, key: &str) -> Vec<String> {
        strings(self.raw.get(key))
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        self.raw
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }

    /// This version's notes, blank lines left out.
    pub fn notes(&self) -> Vec<String> {
        self.strings("releaseNotes")
            .into_iter()
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty())
            .collect()
    }

    /// The files this system leaves out (`platformExcludeGlobs.mac|windows|linux`).
    pub fn platform_excludes(&self) -> Vec<String> {
        let os = if cfg!(target_os = "macos") {
            "mac"
        } else if cfg!(windows) {
            "windows"
        } else {
            "linux"
        };
        strings(self.raw.get("platformExcludeGlobs").and_then(|p| p.get(os)))
    }

    /// Folders the pack only adds to; the updater's defaults when the manifest names none.
    pub fn additive_dirs(&self) -> Vec<String> {
        match self.raw.get("additiveDirs") {
            Some(v) if v.is_array() => strings(Some(v)),
            _ => [
                "shaderpacks",
                "resourcepacks",
                "schematics",
                "saves",
                "screenshots",
            ]
            .map(str::to_owned)
            .to_vec(),
        }
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// An HTTPS address on a public host: what the updater accepts as an official copy.
fn is_official(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = host.trim_start_matches('[');
    let host = host
        .split([']', ':'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    !matches!(host.as_str(), "" | "localhost" | "127.0.0.1" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_reads_with_its_official_copies_and_blobs() {
        let m = Manifest::parse(
            br#"{"format": 2, "packId": "p", "version": "1.0.0", "files": [
                {"path": "mods/a.jar", "size": 3, "sha1": "A9993E364706816ABA3E25717850C26C9CD0D89D",
                 "downloads": ["https://cdn.modrinth.com/a.jar", "http://x/a.jar", "https://localhost/a"],
                 "downloadPath": "blobs/ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}
            ]}"#,
        )
        .unwrap();
        let f = &m.files[0];
        assert_eq!(f.sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(f.official, ["https://cdn.modrinth.com/a.jar"]);
        assert!(f.remote.as_deref().unwrap().starts_with("blobs/"));
    }

    #[test]
    fn unsafe_or_broken_manifests_are_refused() {
        for bad in [
            r#"{"files": []}"#,
            r#"{"files": [{"path": "../x", "sha1": "a9993e364706816aba3e25717850c26c9cd0d89d"}]}"#,
            r#"{"files": [{"path": "x", "sha1": "abc"}]}"#,
            r#"{"files": [{"path": "x", "sha1": "a9993e364706816aba3e25717850c26c9cd0d89d", "downloadPath": "../y"}]}"#,
        ] {
            assert!(Manifest::parse(bad.as_bytes()).is_err(), "{bad}");
        }
        let twice = Manifest::parse(
            br#"{"files": [{"path": "Mods/a", "sha1": "a9993e364706816aba3e25717850c26c9cd0d89d"},
                           {"path": "mods/A", "sha1": "a9993e364706816aba3e25717850c26c9cd0d89d"}]}"#,
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert!(twice
            .validate(&std::fs::canonicalize(dir.path()).unwrap())
            .is_err());
    }
}
