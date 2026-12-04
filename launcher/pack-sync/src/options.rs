//! The pack's player options (`playerOptions`): default `key:value` lines in `options.txt`, and
//! resource packs the server needs, enabled on top of the player's own. Same rules as the
//! updater's `apply_option_defaults` and `ensure_required_resource_packs`.
use serde_json::Value;
use std::path::Path;

/// The file's `key:value` lines.
fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read(path)
        .map(|b| {
            String::from_utf8_lossy(&b)
                .trim_start_matches('\u{feff}')
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn value_of(lines: &[String], key: &str) -> Option<String> {
    lines.iter().find_map(|l| {
        l.split_once(':')
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| v.to_owned())
    })
}

/// `key:value` set in `path` (replacing each line of that key, or added at the end).
fn set_line(path: &Path, key: &str, value: &str) -> std::io::Result<()> {
    let mut lines = read_lines(path);
    let mut found = false;
    for line in &mut lines {
        if line.split_once(':').is_some_and(|(k, _)| k == key) {
            *line = format!("{key}:{value}");
            found = true;
        }
    }
    if !found {
        lines.push(format!("{key}:{value}"));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, lines.join("\n") + "\n")
}

/// The option files the pack names (`targets`), `options.txt` when none.
pub fn targets(manifest: &Value) -> Vec<String> {
    let config = &manifest["playerOptions"];
    match config.get("targets").and_then(Value::as_array) {
        Some(t) if !t.is_empty() => t
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .collect(),
        _ => vec!["options.txt".into()],
    }
}

/// Writes the pack's default options into the file at `path` (`rel` in the instance). `apply`:
/// `missing` only writes a file that doesn't exist yet; any other mode sets each key whose value
/// differs. `backup` runs before an existing file is first changed. How many lines changed.
pub fn apply_defaults(
    manifest: &Value,
    path: &Path,
    backup: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> Result<usize, String> {
    let config = &manifest["playerOptions"];
    let Some(defaults) = config.get("defaults").and_then(Value::as_object) else {
        return Ok(0);
    };
    let mode = config
        .get("apply")
        .and_then(Value::as_str)
        .unwrap_or("missing");
    let exists = path.is_file();
    if defaults.is_empty() || (mode == "missing" && exists) {
        return Ok(0);
    }
    let lines = read_lines(path);
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    let pending: Vec<(String, String)> = defaults
        .iter()
        .map(|(k, v)| (k.clone(), text(v)))
        .filter(|(k, v)| value_of(&lines, k).as_ref() != Some(v))
        .collect();
    if pending.is_empty() {
        return Ok(0);
    }
    if exists {
        backup(path)?;
    }
    for (k, v) in &pending {
        set_line(path, k, v).map_err(|e| e.to_string())?;
    }
    Ok(pending.len())
}

/// Enables the resource packs the server needs (`requiredResourcePacks`) last, so they win, in
/// an existing `options.txt`; the player's own stay. A `file/` pack not synced yet waits.
pub fn require_packs(
    manifest: &Value,
    root: &Path,
    path: &Path,
    backup: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> Result<bool, String> {
    let config = &manifest["playerOptions"];
    let Some(requested) = config
        .get("requiredResourcePacks")
        .and_then(Value::as_array)
    else {
        return Ok(false);
    };
    let mut required: Vec<String> = Vec::new();
    for v in requested {
        let id = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        let id = id.trim().to_owned();
        if id.is_empty() || required.contains(&id) {
            continue;
        }
        if let Some(file) = id.strip_prefix("file/") {
            match crate::paths::join_safe(root, &format!("resourcepacks/{file}")) {
                Ok(p) if p.is_file() => {}
                _ => continue,
            }
        }
        required.push(id);
    }
    if required.is_empty() || !path.is_file() {
        return Ok(false);
    }
    let lines = read_lines(path);
    let current: Vec<String> = match value_of(&lines, "resourcePacks") {
        None => vec!["vanilla".into()],
        Some(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Array(a)) if a.iter().all(Value::is_string) => a
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => return Ok(false),
        },
    };
    let mut desired: Vec<String> = current
        .iter()
        .filter(|p| !required.contains(p))
        .cloned()
        .collect();
    desired.extend(required);
    if config.get("ensureModResourcesBaseline") == Some(&Value::Bool(true))
        && !desired.iter().any(|p| p == "mod_resources")
    {
        let at = desired
            .iter()
            .position(|p| p == "vanilla")
            .map_or(0, |i| i + 1);
        desired.insert(at, "mod_resources".into());
    }
    if desired == current {
        return Ok(false);
    }
    backup(path)?;
    let value = serde_json::to_string(&desired).map_err(|e| e.to_string())?;
    set_line(path, "resourcePacks", &value).map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_fill_and_required_packs_go_on_top() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("options.txt");
        std::fs::write(
            &path,
            "lang:en_us\nresourcePacks:[\"vanilla\",\"file/mine.zip\"]\n",
        )
        .unwrap();
        let m = json!({"playerOptions": {"apply": "missing-keys",
            "defaults": {"lang": "zh_cn", "renderDistance": 8},
            "requiredResourcePacks": ["server_zh", "file/absent.zip"]}});
        let mut backups = 0;
        let mut backup = |_: &Path| -> Result<(), String> {
            backups += 1;
            Ok(())
        };
        assert_eq!(apply_defaults(&m, &path, &mut backup).unwrap(), 2);
        assert!(require_packs(&m, dir.path(), &path, &mut backup).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("lang:zh_cn\n") && text.contains("renderDistance:8\n"),
            "{text}"
        );
        assert!(
            text.contains(r#"resourcePacks:["vanilla","file/mine.zip","server_zh"]"#),
            "{text}"
        );
        // Done once: the second time changes nothing.
        assert!(!require_packs(&m, dir.path(), &path, &mut backup).unwrap());
        assert_eq!(apply_defaults(&m, &path, &mut backup).unwrap(), 0);
        // "missing": an existing file is the player's.
        let only_new = json!({"playerOptions": {"defaults": {"lang": "ja_jp"}}});
        assert_eq!(apply_defaults(&only_new, &path, &mut backup).unwrap(), 0);
        assert_eq!(backups, 2);
    }
}
