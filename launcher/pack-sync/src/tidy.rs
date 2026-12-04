//! The updater's cleanups (`cleanup`), each on unless the pack turns it off: Sinytra Connector's
//! cache, a launcher's modpack repair index (it would put back what the pack removed), and mods
//! the pack replaced that are still in `mods/` under another name.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Removes `mods/.connector`, Connector's cache of transformed mods.
pub fn connector_cache(root: &Path) -> bool {
    let cache = root.join("mods").join(".connector");
    cache.is_dir() && std::fs::remove_dir_all(cache).is_ok()
}

/// `path` moved into `folder`, under a dated name if its own is taken.
fn set_aside(path: &Path, folder: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let name = path.file_name().unwrap_or_default();
    let mut dest = folder.join(name);
    if dest.exists() {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let stamp = chrono::Local::now().format("%Y%m%d%H%M%S");
        dest = folder.join(format!("{stem}.{stamp}{ext}"));
    }
    std::fs::rename(path, &dest)?;
    Ok(dest)
}

/// Sets aside `modrinth.index.json` in the instance, so a launcher's repair doesn't undo the pack.
pub fn repair_index(root: &Path) -> bool {
    let index = root.join("modrinth.index.json");
    index.is_file() && set_aside(&index, &root.join("_disabled_launcher_repair")).is_ok()
}

/// The mod id a jar declares (Fabric, Quilt, Forge, NeoForge, old `mcmod.info`), lower-case.
fn mod_id(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(file).ok()?;
    let mut read = |name: &str| -> Option<String> {
        let mut entry = zip.by_name(name).ok()?;
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text).ok()?;
        Some(text.trim_start_matches('\u{feff}').to_owned())
    };
    for name in ["fabric.mod.json", "quilt.mod.json"] {
        if let Some(v) = read(name).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        {
            let id = v["id"].as_str().or(v["quilt_loader"]["id"].as_str());
            if let Some(id) = id.filter(|i| !i.is_empty()) {
                return Some(id.to_lowercase());
            }
        }
    }
    for name in ["META-INF/mods.toml", "META-INF/neoforge.mods.toml"] {
        if let Some(text) = read(name) {
            for line in text.lines().map(str::trim) {
                if line.starts_with("modId") {
                    if let Some((_, v)) = line.split_once('=') {
                        return Some(v.trim().trim_matches(['"', '\'']).to_lowercase());
                    }
                }
            }
        }
    }
    read("mcmod.info")
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v[0]["modid"].as_str().map(str::to_lowercase))
}

/// Moves to `_disabled_mod_duplicates/` the jars in `mods/` that duplicate one the pack lists:
/// the same bytes under another name, or the same mod id twice (the pack's own, else the newest,
/// stays). `managed`: the pack's `mods/*.jar` paths (lower-case) and their SHA-1s. How many moved.
pub fn duplicate_mods(root: &Path, managed: &[(String, String)]) -> usize {
    let mods = root.join("mods");
    let jars = |dir: &Path| -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jar")))
            .collect();
        out.sort();
        out
    };
    if !mods.is_dir() {
        return 0;
    }
    let paths: HashSet<&str> = managed.iter().map(|(p, _)| p.as_str()).collect();
    let hashes: HashSet<&str> = managed.iter().map(|(_, h)| h.as_str()).collect();
    let rel = |p: &Path| {
        format!(
            "mods/{}",
            p.file_name().unwrap_or_default().to_string_lossy()
        )
        .to_lowercase()
    };
    let disabled = root.join("_disabled_mod_duplicates");
    let mut moved = 0;
    for jar in jars(&mods) {
        if paths.contains(rel(&jar).as_str()) {
            continue;
        }
        if crate::sha1_file(&jar).is_ok_and(|h| hashes.contains(h.as_str()))
            && set_aside(&jar, &disabled).is_ok()
        {
            moved += 1;
        }
    }
    let mut groups: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for jar in jars(&mods) {
        if let Some(id) = mod_id(&jar) {
            groups.entry(id).or_default().push(jar);
        }
    }
    for (_, group) in groups.into_iter().filter(|(_, g)| g.len() > 1) {
        let rank = |p: &PathBuf| {
            let modified = std::fs::metadata(p).and_then(|m| m.modified()).ok();
            (paths.contains(rel(p).as_str()), modified)
        };
        let keep = group.iter().max_by_key(|p| rank(p)).cloned();
        for jar in group {
            if Some(&jar) != keep.as_ref() && set_aside(&jar, &disabled).is_ok() {
                moved += 1;
            }
        }
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn jar(path: &Path, name: &str, text: &str) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn an_older_copy_of_the_packs_mod_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let mods = dir.path().join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        jar(
            &mods.join("jei-1.0.jar"),
            "META-INF/neoforge.mods.toml",
            "[[mods]]\nmodId = \"JEI\"\n",
        );
        jar(
            &mods.join("jei-2.0.jar"),
            "META-INF/mods.toml",
            "[[mods]]\nmodId=\"jei\"\n",
        );
        jar(
            &mods.join("sodium.jar"),
            "fabric.mod.json",
            r#"{"id": "sodium"}"#,
        );
        let sha = crate::sha1_file(&mods.join("jei-2.0.jar")).unwrap();
        let moved = duplicate_mods(dir.path(), &[("mods/jei-2.0.jar".into(), sha)]);
        assert_eq!(moved, 1);
        assert!(mods.join("jei-2.0.jar").is_file() && mods.join("sodium.jar").is_file());
        assert!(dir
            .path()
            .join("_disabled_mod_duplicates/jei-1.0.jar")
            .is_file());
    }
}
