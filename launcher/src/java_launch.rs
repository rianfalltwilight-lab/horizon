//! The command that starts the real Minecraft: Java Edition, read from its version JSON as the
//! official launcher reads it: the main class, the classpath of this system's libraries and the
//! client jar, the JVM and game arguments with their rules and `${…}` placeholders (or the old
//! `minecraftArguments` line), an old version's natives unpacked into a folder of their own, and
//! the logging setup Mojang gives (for 1.7 to 1.18, the one that keeps Log4Shell out).
//!
//! The files are where `mojang::download` puts them: `versions/`, `libraries/` and `assets/` in
//! one game folder. Nothing here reaches the network.

use crate::mojang;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Who plays: the account's name, UUID, Minecraft access token and Xbox user id.
pub struct Player {
    pub name: String,
    pub uuid: String,
    pub token: String,
    pub xuid: String,
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Player({}, <token hidden>)", self.name)
    }
}

/// Everything the command needs besides the version JSON.
pub struct Launch<'a> {
    /// Holds `versions/`, `libraries/`, `assets/`.
    pub minecraft: &'a Path,
    /// The instance's game folder (saves, options.txt, mods).
    pub game_dir: &'a Path,
    /// Where an old version's natives are unpacked.
    pub natives: &'a Path,
    /// The `java` program.
    pub java: &'a Path,
    pub memory_mb: u32,
    /// The player's own JVM arguments.
    pub jvm_args: &'a [String],
    pub player: &'a Player,
    /// `osx`, `linux` or `windows`, as version files name systems.
    pub os: &'a str,
    /// The window's size (`--width`, `--height`); none: the game's own 854×480.
    pub window: Option<(u32, u32)>,
    /// A server to join once the game has started: `host` or `host:port`.
    pub server: Option<&'a str>,
}

impl Launch<'_> {
    /// The optional features of a version's argument rules this launch turns on
    /// (<https://minecraft.wiki/w/Client.json>).
    fn features(&self) -> Vec<&'static str> {
        let mut on = Vec::new();
        if self.window.is_some() {
            on.push("has_custom_resolution");
        }
        if self.server.is_some() {
            on.push("is_quick_play_multiplayer");
        }
        on
    }
}

/// `host:port` as the game's arguments before 1.20 take it: `--server host --port port`
/// (25565 when none is given; an IPv6 address keeps its own colons).
fn host_and_port(address: &str) -> (&str, u16) {
    match address.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => match port.parse() {
            Ok(port) => (host.trim_matches(['[', ']']), port),
            Err(_) => (address, 25565),
        },
        _ => (address, 25565),
    }
}

/// Whether one of `args`' rules asks for `feature`.
fn mentions(args: &Value, feature: &str) -> bool {
    args.as_array().into_iter().flatten().any(|a| {
        a["rules"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|r| r["features"].get(feature).is_some())
    })
}

/// This system's name in version files.
pub fn os_name() -> &'static str {
    match crate::sources::Os::current() {
        crate::sources::Os::Linux => "linux",
        crate::sources::Os::MacOs => "osx",
        crate::sources::Os::Windows => "windows",
    }
}

/// Whether a rule list lets this system in: the last matching rule decides; no rules allow.
/// The optional features (demo, custom resolution, quick play) are on only when named in `on`.
fn allowed(rules: &Value, os: &str, on: &[&str]) -> bool {
    let Some(rules) = rules.as_array() else {
        return true;
    };
    let arch_matches = |arch: &str| match arch {
        "x86" => cfg!(target_arch = "x86"),
        "arm64" | "aarch64" => cfg!(target_arch = "aarch64"),
        "x86_64" | "amd64" => cfg!(target_arch = "x86_64"),
        _ => false,
    };
    let mut allow = false;
    for rule in rules {
        let system = &rule["os"];
        let matches = system["name"].as_str().is_none_or(|n| n == os)
            && system["arch"].as_str().is_none_or(arch_matches)
            && rule["features"].as_object().is_none_or(|f| {
                f.iter()
                    .all(|(name, v)| v.as_bool() == Some(on.contains(&name.as_str())))
            });
        if matches {
            allow = rule["action"] == "allow";
        }
    }
    allow
}

/// A version file.
pub fn read(path: &Path) -> Result<Value, String> {
    fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|e| e.to_string()))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// A library's name without its version: `group:artifact[:classifier]`.
fn library_key(library: &Value) -> String {
    let mut parts = library["name"].as_str().unwrap_or_default().split(':');
    let (group, artifact) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    match parts.nth(1) {
        Some(classifier) => format!("{group}:{artifact}:{classifier}"),
        None => format!("{group}:{artifact}"),
    }
}

/// A version with what it `inheritsFrom` (a loader's profile on the game's version) merged in, as
/// the official launcher reads it: the child's fields over the parent's, its libraries first (a
/// parent's library it names again is left out), its arguments after the parent's, and the
/// parent's client jar (`jar`) unless it names its own (Forge's copy of it).
pub fn resolve(version: Value, minecraft: &Path) -> Result<Value, String> {
    resolve_from(version, minecraft, &mut Vec::new())
}

/// `resolve`, with the ids already on the way down: a version met twice is a loop.
fn resolve_from(version: Value, minecraft: &Path, seen: &mut Vec<String>) -> Result<Value, String> {
    let Some(parent) = version["inheritsFrom"].as_str() else {
        return Ok(version);
    };
    let id = version["id"].as_str().unwrap_or_default();
    seen.push(id.to_owned());
    if seen.iter().any(|s| s == parent) {
        return Err(format!("{id}: inheritsFrom loops"));
    }
    let file = minecraft
        .join("versions")
        .join(mojang::relative(parent)?)
        .join(format!("{parent}.json"));
    let mut merged = resolve_from(read(&file)?, minecraft, seen)?;
    let jar = version["jar"]
        .as_str()
        .or(merged["jar"].as_str())
        .or(merged["id"].as_str())
        .unwrap_or(parent)
        .to_string();
    let own: Vec<Value> = version["libraries"].as_array().cloned().unwrap_or_default();
    let named: std::collections::HashSet<String> = own.iter().map(library_key).collect();
    let mut libraries = own;
    libraries.extend(
        merged["libraries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| !named.contains(&library_key(l)))
            .cloned(),
    );
    for side in ["game", "jvm"] {
        let mut list = merged["arguments"][side]
            .as_array()
            .cloned()
            .unwrap_or_default();
        list.extend(
            version["arguments"][side]
                .as_array()
                .into_iter()
                .flatten()
                .cloned(),
        );
        if !list.is_empty() {
            merged["arguments"][side] = Value::Array(list);
        }
    }
    for (key, value) in version.as_object().into_iter().flatten() {
        if !matches!(key.as_str(), "libraries" | "arguments" | "inheritsFrom") {
            merged[key] = value.clone();
        }
    }
    merged["libraries"] = Value::Array(libraries);
    merged["jar"] = jar.into();
    Ok(merged)
}

/// The libraries this system uses, then the client jar (a loader's: the game's, `jar`).
pub fn classpath(version: &Value, minecraft: &Path, os: &str) -> Result<Vec<PathBuf>, String> {
    let id = version["id"].as_str().ok_or("The version file has no id")?;
    let jar = version["jar"].as_str().unwrap_or(id);
    let mut paths: Vec<PathBuf> = Vec::new();
    for library in version["libraries"].as_array().into_iter().flatten() {
        if !allowed(&library["rules"], os, &[]) {
            continue;
        }
        if let Some(path) = library["downloads"]["artifact"]["path"].as_str() {
            let path = minecraft.join("libraries").join(mojang::relative(path)?);
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths.push(
        minecraft
            .join("versions")
            .join(mojang::relative(jar)?)
            .join(format!("{jar}.jar")),
    );
    Ok(paths)
}

/// What a resolved version needs on disk that isn't there whole, found before each start the way
/// other launchers check: by presence and listed size, which costs a look at each file and no
/// reading. `client` is the vanilla version whose `downloads.client` the jar comes from.
#[derive(Debug, Default)]
pub struct Missing {
    /// Libraries, the client jar and the asset index: the game doesn't start without them.
    pub required: Vec<crate::downloads::Artifact>,
    /// Assets (sounds, languages): the game starts without them, partly silent.
    pub optional: Vec<crate::downloads::Artifact>,
    /// A library with no address to fetch it from is gone: a loader's installer made it.
    pub made_by_installer: bool,
}

pub fn missing(
    version: &Value,
    minecraft: &Path,
    os: &str,
    client: &str,
) -> Result<Missing, String> {
    let mut out = Missing::default();
    let whole = |path: &Path, size: Option<u64>| {
        fs::metadata(path).is_ok_and(|m| m.is_file() && size.is_none_or(|s| m.len() == s))
    };
    let mut need = |list: &mut Vec<crate::downloads::Artifact>, listed: &Value, path: PathBuf| {
        let size = listed["size"].as_u64();
        if whole(&path, size) {
            return;
        }
        match (listed["url"].as_str(), listed["sha1"].as_str()) {
            (Some(url), Some(sha1)) if !url.is_empty() => {
                if !list.iter().any(|a| a.path == path) {
                    list.push(crate::downloads::Artifact {
                        url: url.to_owned(),
                        sha1: sha1.to_owned(),
                        size,
                        path,
                    })
                }
            }
            _ => out.made_by_installer = true,
        }
    };
    let mut required = Vec::new();
    for library in version["libraries"].as_array().into_iter().flatten() {
        if !allowed(&library["rules"], os, &[]) {
            continue;
        }
        let artifact = &library["downloads"]["artifact"];
        if let Some(path) = artifact["path"].as_str() {
            let path = minecraft.join("libraries").join(mojang::relative(path)?);
            need(&mut required, artifact, path);
        }
    }
    let jar = version["jar"]
        .as_str()
        .or(version["id"].as_str())
        .unwrap_or(client);
    if jar == client && version["downloads"]["client"].is_object() {
        let path = minecraft
            .join("versions")
            .join(mojang::relative(jar)?)
            .join(format!("{jar}.jar"));
        need(&mut required, &version["downloads"]["client"], path);
    }
    let index = &version["assetIndex"];
    let mut optional = Vec::new();
    if let Some(id) = index["id"].as_str() {
        let path = minecraft
            .join("assets/indexes")
            .join(mojang::relative(&format!("{id}.json"))?);
        need(&mut required, index, path.clone());
        if let Ok(objects) = fs::read(&path).map(|b| serde_json::from_slice::<Value>(&b)) {
            for object in objects
                .ok()
                .as_ref()
                .and_then(|o| o["objects"].as_object())
                .into_iter()
                .flatten()
                .map(|(_, o)| o)
            {
                let Some(hash) = object["hash"]
                    .as_str()
                    .filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                else {
                    continue;
                };
                let listed = serde_json::json!({
                    "url": format!("{}/{}/{hash}", mojang::OBJECTS, &hash[..2]),
                    "sha1": hash,
                    "size": object["size"],
                });
                let path = minecraft.join("assets/objects").join(&hash[..2]).join(hash);
                need(&mut optional, &listed, path);
            }
        }
    }
    // An index that must be downloaded first is followed by its assets on the next start.
    out.required = required;
    out.optional = optional;
    Ok(out)
}

/// Unpacks this system's natives of an old version (a library's classifier) into `to`, without
/// what the library's `extract.exclude` names (META-INF/). Versions since 1.19 have none.
pub fn unpack_natives(
    version: &Value,
    minecraft: &Path,
    os: &str,
    to: &Path,
) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for library in version["libraries"].as_array().into_iter().flatten() {
        if !allowed(&library["rules"], os, &[]) {
            continue;
        }
        let Some(key) = mojang::native_classifier(library, os) else {
            continue;
        };
        let Some(path) = library["downloads"]["classifiers"][key.as_str()]["path"].as_str() else {
            continue;
        };
        let jar = minecraft.join("libraries").join(mojang::relative(path)?);
        let exclude: Vec<&str> = library["extract"]["exclude"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let file = fs::File::open(&jar).map_err(|e| format!("{}: {e}", jar.display()))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", jar.display()))?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            let Some(name) = entry.enclosed_name() else {
                continue;
            };
            let text = name.to_string_lossy().replace('\\', "/");
            if entry.is_dir() || exclude.iter().any(|x| text.starts_with(x)) {
                continue;
            }
            let out = to.join(&name);
            fs::create_dir_all(out.parent().unwrap()).map_err(|e| e.to_string())?;
            let mut file = fs::File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            std::io::copy(&mut entry, &mut file).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Where an old version reads its assets by name (`virtual` indexes, `map_to_resources`), with
/// the objects copied there once; the asset store itself for every other version.
pub fn game_assets(version: &Value, minecraft: &Path, game_dir: &Path) -> Result<PathBuf, String> {
    let id = version["assetIndex"]["id"].as_str().unwrap_or("legacy");
    let assets = minecraft.join("assets");
    let index = assets
        .join("indexes")
        .join(mojang::relative(&format!("{id}.json"))?);
    let Ok(text) = fs::read_to_string(&index) else {
        return Ok(assets);
    };
    let index: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", index.display()))?;
    let to = if index["map_to_resources"] == true {
        game_dir.join("resources")
    } else if index["virtual"] == true {
        assets.join("virtual").join(mojang::relative(id)?)
    } else {
        return Ok(assets);
    };
    for (name, object) in index["objects"].as_object().into_iter().flatten() {
        let Some(hash) = object["hash"].as_str().filter(|h| h.len() == 40) else {
            continue;
        };
        let out = to.join(mojang::relative(name)?);
        if !out.is_file() {
            let from = assets.join("objects").join(&hash[..2]).join(hash);
            fs::create_dir_all(out.parent().unwrap())
                .and_then(|_| fs::copy(&from, &out))
                .map_err(|e| format!("{}: {e}", from.display()))?;
        }
    }
    Ok(to)
}

/// The arguments of one list (`arguments.jvm` or `arguments.game`), their rules applied.
fn list(args: &Value, os: &str, on: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for arg in args.as_array().into_iter().flatten() {
        match arg {
            Value::String(s) => out.push(s.clone()),
            Value::Object(o) if allowed(&o["rules"], os, on) => match &o["value"] {
                Value::String(s) => out.push(s.clone()),
                Value::Array(values) => {
                    out.extend(values.iter().filter_map(Value::as_str).map(String::from))
                }
                _ => {}
            },
            _ => {}
        }
    }
    out
}

/// `${name}` replaced by its value; an unknown one stays as written.
fn fill(arg: &str, vars: &HashMap<&str, String>) -> String {
    let mut out = String::new();
    let mut rest = arg;
    while let Some(start) = rest.find("${") {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        out.push_str(&rest[..start]);
        let key = &rest[start + 2..start + len];
        match vars.get(key) {
            Some(value) => out.push_str(value),
            None => out.push_str(&rest[start..start + len + 1]),
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out
}

/// The command that starts `version` (its JSON) as `launch` says, run in the game folder.
/// Unpacks natives and lays out old assets first.
pub fn command(version: &Value, launch: &Launch) -> Result<Command, String> {
    let id = version["id"].as_str().ok_or("The version file has no id")?;
    let main = version["mainClass"]
        .as_str()
        .ok_or("The version file has no mainClass")?;
    let separator = if cfg!(windows) { ";" } else { ":" };
    let classpath = classpath(version, launch.minecraft, launch.os)?;
    unpack_natives(version, launch.minecraft, launch.os, launch.natives)?;
    let assets = launch.minecraft.join("assets");
    let game_assets = game_assets(version, launch.minecraft, launch.game_dir)?;
    let path = |p: &Path| p.to_string_lossy().into_owned();
    let p = launch.player;
    let vars: HashMap<&str, String> = HashMap::from([
        ("auth_player_name", p.name.clone()),
        ("auth_uuid", p.uuid.clone()),
        ("auth_access_token", p.token.clone()),
        ("auth_session", format!("token:{}:{}", p.token, p.uuid)),
        ("auth_xuid", p.xuid.clone()),
        ("clientid", String::new()),
        ("user_type", "msa".into()),
        ("user_properties", "{}".into()),
        ("version_name", id.to_string()),
        (
            "version_type",
            version["type"].as_str().unwrap_or("release").into(),
        ),
        ("game_directory", path(launch.game_dir)),
        ("assets_root", path(&assets)),
        ("game_assets", path(&game_assets)),
        (
            "assets_index_name",
            version["assetIndex"]["id"]
                .as_str()
                .unwrap_or("legacy")
                .into(),
        ),
        ("natives_directory", path(launch.natives)),
        (
            "library_directory",
            path(&launch.minecraft.join("libraries")),
        ),
        ("classpath_separator", separator.into()),
        (
            "classpath",
            classpath
                .iter()
                .map(|c| path(c))
                .collect::<Vec<_>>()
                .join(separator),
        ),
        ("launcher_name", "horizon-launcher".into()),
        (
            "resolution_width",
            launch.window.map(|w| w.0.to_string()).unwrap_or_default(),
        ),
        (
            "resolution_height",
            launch.window.map(|w| w.1.to_string()).unwrap_or_default(),
        ),
        (
            "quickPlayMultiplayer",
            launch.server.unwrap_or_default().to_string(),
        ),
        ("launcher_version", env!("CARGO_PKG_VERSION").into()),
    ]);
    let mut jvm = vec![
        format!("-Xmx{}M", launch.memory_mb),
        // Whatever the logging setup, never look names up in log messages.
        "-Dlog4j2.formatMsgNoLookups=true".to_string(),
    ];
    let logging = &version["logging"]["client"];
    if let (Some(arg), Some(file)) = (logging["argument"].as_str(), logging["file"]["id"].as_str())
    {
        let config = launch
            .minecraft
            .join("assets")
            .join("log_configs")
            .join(mojang::relative(file)?);
        jvm.push(arg.replace("${path}", &path(&config)));
    }
    let arguments = &version["arguments"];
    let (mut jvm_list, mut game) = (Vec::new(), Vec::new());
    // Before 1.13: one line of game arguments, and the JVM's natives and classpath. A loader's
    // profile on such a version adds its own lists after them.
    if let Some(line) = version["minecraftArguments"].as_str() {
        jvm_list.extend(
            [
                "-Djava.library.path=${natives_directory}",
                "-cp",
                "${classpath}",
            ]
            .map(String::from),
        );
        game.extend(line.split_whitespace().map(String::from));
    }
    let on = launch.features();
    jvm_list.extend(list(&arguments["jvm"], launch.os, &on));
    game.extend(list(&arguments["game"], launch.os, &on));
    // Versions whose rules don't ask for them still take the arguments (since 1.6.1): the
    // window's size, and before 1.20 (23w14a) a server as `--server` and `--port`.
    // <https://minecraft.wiki/w/Java_Edition_client_command_line_arguments>
    if let Some((width, height)) = launch
        .window
        .filter(|_| !mentions(&arguments["game"], "has_custom_resolution"))
    {
        game.extend(["--width".into(), width.to_string()]);
        game.extend(["--height".into(), height.to_string()]);
    }
    if let Some(server) = launch
        .server
        .filter(|_| !mentions(&arguments["game"], "is_quick_play_multiplayer"))
    {
        let (host, port) = host_and_port(server);
        game.extend(["--server".into(), host.to_string()]);
        game.extend(["--port".into(), port.to_string()]);
    }
    jvm.extend(jvm_list.iter().map(|a| fill(a, &vars)));
    jvm.extend(launch.jvm_args.iter().cloned());
    // Windows cuts a command line at 32767 characters, which a modpack's classpath passes: the
    // JVM's arguments then go in a file the JVM reads them from (`@file`, Java 9 and later).
    let length: usize = jvm.iter().chain(&game).map(|a| a.len() + 3).sum();
    if cfg!(windows)
        && length > WINDOWS_LINE
        && version["javaVersion"]["majorVersion"].as_u64() >= Some(9)
    {
        let file = launch.game_dir.join(".rekindle-jvm-args.txt");
        fs::write(&file, argfile(&jvm)).map_err(|e| format!("{}: {e}", file.display()))?;
        jvm = vec![format!("@{}", path(&file))];
    }
    let mut cmd = Command::new(launch.java);
    cmd.current_dir(launch.game_dir)
        .args(&jvm)
        .arg(main)
        .args(game.iter().map(|a| fill(a, &vars)));
    Ok(cmd)
}

/// Under Windows' longest command line, with room for the program's own path.
const WINDOWS_LINE: usize = 30_000;

/// `args` as a Java argument file: one to a line, each quoted, a backslash or a quote in it
/// escaped as the JVM reads them.
fn argfile(args: &[String]) -> String {
    args.iter()
        .map(|a| format!("\"{}\"\n", a.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect()
}

#[cfg(test)]
#[path = "java_launch/tests.rs"]
mod tests;
