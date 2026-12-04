//! The registry as Horizon's download server lists it ([`horizon_addresses::MOD_INDEX`]): one flat
//! `mods` list, each project's newest file with its size and SHA-256, and the projects taken down
//! (`skipped_revoked`). It has no author keys, pages, or the facts of each file's manifest (API
//! line, side, capabilities): [`to_index`] reads it as an index of schema 1 whose versions leave
//! those out, and [`with_file_facts`] takes them from the downloaded file once its size and
//! SHA-256 are the list's, before the usual check (`index::check_file`) compares the two.
use horizon_platform::mod_package::index::{self, Index};
use serde_json::{json, Value};
use std::path::Path;

/// Where a project of the flat list points as its "source": its page on the site, which marks the
/// project as one the flat list described ([`described_only`]).
fn page(id: &str) -> String {
    format!("{}/{id}", super::SITE)
}

/// Whether `p` came from the flat list: its versions don't carry their files' facts.
pub(super) fn described_only(p: &index::Project) -> bool {
    p.source == page(&p.id)
}

/// `text` as an index: the flat list converted, any other text parsed as it is.
pub(super) fn parse(text: &str, local: bool) -> Result<Index, String> {
    let converted = to_index(text);
    let text = converted.as_deref().unwrap_or(text);
    match local {
        true => Index::parse_local(text),
        false => Index::parse(text),
    }
}

/// The flat list as an index's JSON; None when `text` is not a flat list (an index already, or
/// not JSON).
fn to_index(text: &str) -> Option<String> {
    let list: Value = serde_json::from_str(text).ok()?;
    if list.get("schema").is_some() {
        return None;
    }
    let mods = list.get("mods")?.as_array()?;
    let s = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_owned();
    let strings = |v: &Value, key: &str| -> Vec<String> {
        v[key]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let projects: Vec<Value> = mods
        .iter()
        .map(|m| {
            let (id, kind, file) = (s(m, "id"), s(m, "kind"), s(m, "file"));
            // A shader pack's line decides whether the game can load it at all: the flat list is
            // made for this game's, and the file's own manifest is read again before it installs.
            let api = match kind.as_str() {
                "shader" => horizon_shader_api::API.to_owned(),
                _ => String::new(),
            };
            json!({
                "id": id,
                "kind": kind,
                "name": s(m, "name"),
                "summary": s(m, "summary"),
                "authors": strings(m, "authors"),
                "license": s(m, "license"),
                "source": page(&id),
                "categories": strings(m, "categories"),
                "tags": strings(m, "tags"),
                "versions": [{
                    "version": s(m, "version"),
                    "published": s(m, "published"),
                    "api": api,
                    "game": s(m, "game"),
                    "file": {
                        "name": file,
                        "url": format!("{}{file}", horizon_addresses::MOD_FILES),
                        "size": m["size"].as_u64().unwrap_or(0),
                        "sha256": s(m, "sha256").to_ascii_lowercase(),
                    },
                }],
            })
        })
        .collect();
    let revoked: Vec<Value> = list["skipped_revoked"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|id| json!({"id": id, "reason": "taken down from Horizon's registry"}))
        .collect();
    Some(
        json!({
            "schema": 1,
            "generated": s(&list, "generated_at"),
            "projects": projects,
            "revoked": revoked,
        })
        .to_string(),
    )
}

/// `v` as the check compares it with the file at `path`: unchanged for a project an index
/// describes in full; for one of the flat list, with the API line, side, capabilities and
/// requirements of the file's own manifest, read only once the file's size and SHA-256 are the
/// list's (so nothing but the reviewed file is read).
pub(super) fn with_file_facts(
    p: &index::Project,
    v: &index::Version,
    path: &Path,
) -> Result<index::Version, String> {
    if !described_only(p) {
        return Ok(v.clone());
    }
    let size = std::fs::metadata(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    if size != v.file.size || index::sha256_file(path)? != v.file.sha256 {
        return Err("it isn't the file the registry lists: nothing was installed".into());
    }
    let facts = index::inspect(&p.kind, path)?;
    let mut filled = v.clone();
    filled.api = facts.api;
    filled.side = facts.side;
    filled.capabilities = facts.capabilities.into();
    filled.requires = facts.requires;
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two projects as the download server lists them (shape of its index.json, 2026-11-29).
    const FLAT: &str = r#"{
        "generated_at": "2026-11-29 19:41 UTC",
        "mirror_base": "https://dl.playhorizon.dev/mods",
        "count": 2,
        "skipped_revoked": ["twilightforest"],
        "mods": [
            {"id": "skins_3d", "name": "3D Skins", "kind": "native-mod",
             "summary": "The outer layer of every player's skin drawn as real 3D pixels.",
             "authors": ["_idom_"], "categories": ["decoration"], "tags": ["skins"],
             "license": "MIT", "version": "2.0.1", "published": "2026-11-20", "game": "26.3",
             "file": "skins_3d-2.0.1.hmod",
             "sha256": "a0248c381a0e5f803aa5f4e85152ed8813a7e049699b066506a569e93db1b695",
             "runtime": "native", "uses_mixins": true, "requires_sdk": true, "size": 16512,
             "status": "cached"},
            {"id": "glow", "name": "Glow", "kind": "shader", "summary": "Soft light.",
             "authors": ["a"], "categories": [], "tags": [], "license": "MIT",
             "version": "1.0", "published": "2026-11-01", "game": "26.3",
             "file": "glow-1.0.hshader",
             "sha256": "b0248c381a0e5f803aa5f4e85152ed8813a7e049699b066506a569e93db1b695",
             "runtime": "shader", "uses_mixins": false, "requires_sdk": false, "size": 10,
             "status": "cached"}
        ]
    }"#;

    #[test]
    fn the_flat_list_reads_as_an_index_whose_files_come_from_the_download_server() {
        let index = parse(FLAT, false).unwrap();
        assert!(index.left_out.is_empty(), "{:?}", index.left_out);
        let p = index.project("skins_3d").unwrap();
        assert_eq!(p.kind, index::Kind::NativeMod);
        assert!(described_only(p));
        let v = &p.versions[0];
        assert_eq!((v.version.as_str(), v.game.as_str()), ("2.0.1", "26.3"));
        assert_eq!(
            v.file.url,
            "https://dl.playhorizon.dev/mods/files/skins_3d-2.0.1.hmod"
        );
        assert_eq!(v.file.size, 16512);
        // Taken down: refused whatever its file.
        assert!(index.revoked("twilightforest", &v.file.sha256).is_some());
        // A shader pack is for this game's shader API until its file says otherwise.
        let glow = index.project("glow").unwrap();
        assert!(index.installable(glow, "26.3").is_some());
    }

    #[test]
    fn a_file_not_the_listed_one_is_refused_before_its_manifest_is_read() {
        let index = parse(FLAT, false).unwrap();
        let p = index.project("skins_3d").unwrap();
        let dir = std::env::temp_dir().join(format!("rekindle-flat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("skins_3d-2.0.1.hmod");
        std::fs::write(&path, vec![0u8; 16512]).unwrap();
        let refused = with_file_facts(p, &p.versions[0], &path);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(refused.is_err());
    }

    #[test]
    fn an_index_is_read_as_it_is() {
        let index = parse(r#"{"schema": 1, "projects": []}"#, false).unwrap();
        assert!(index.projects.is_empty());
    }
}
