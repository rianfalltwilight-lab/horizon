//! Syncs against a pack served on this machine, the way the updater's own tests do it.
use super::*;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// A pack server: paths under `/t/` (the token) to bodies. Its files can change between syncs.
struct Server {
    url: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/t/server-manifest.json",
            listener.local_addr().unwrap()
        );
        let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let served = files.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                let body = served.lock().unwrap().get(&path).cloned();
                let mut out = stream;
                let _ = match body {
                    Some(b) => {
                        let _ = write!(
                            out,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            b.len()
                        );
                        out.write_all(&b)
                    }
                    None => out.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    ),
                };
            }
        });
        Self { url, files }
    }

    /// Publishes `files` (path, body) as version `version`, with `extra` manifest fields;
    /// `serve`: whether the files themselves are served (the manifest always is).
    fn publish(&self, version: &str, files: &[(&str, &[u8])], extra: Value, serve: bool) {
        let mut served = self.files.lock().unwrap();
        served.clear();
        let rows: Vec<Value> = files
            .iter()
            .map(|(p, b)| {
                if serve {
                    served.insert(format!("/t/{}", fetch::url_for("", p)), b.to_vec());
                }
                json!({"path": p, "size": b.len(), "sha1": sha1_bytes(b)})
            })
            .collect();
        let mut manifest = json!({
            "format": 2, "packId": "test-pack", "packName": "Test", "version": version,
            "releaseNotes": [format!("notes for {version}")], "files": rows,
        });
        if let (Value::Object(m), Value::Object(e)) = (&mut manifest, extra) {
            m.extend(e);
        }
        served.insert(
            "/t/server-manifest.json".into(),
            serde_json::to_vec(&manifest).unwrap(),
        );
    }
}

fn sha1_bytes(b: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    fetch::hex(&Sha1::digest(b))
}

fn instance() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    (dir, root)
}

fn read(root: &Path, rel: &str) -> Option<Vec<u8>> {
    std::fs::read(root.join(rel)).ok()
}

#[test]
fn a_first_sync_installs_the_pack_and_a_second_changes_nothing() {
    let server = Server::start();
    server.publish(
        "1.0.0",
        &[("mods/a.jar", b"aaa"), ("config/中文 b.toml", b"x = 1")],
        json!({}),
        true,
    );
    let (_dir, root) = instance();
    let report = sync(&root, &server.url, &|_| {}).unwrap();
    assert_eq!((report.downloaded, report.version.as_str()), (2, "1.0.0"));
    assert_eq!(report.notes, ["notes for 1.0.0"]);
    assert_eq!(read(&root, "mods/a.jar").unwrap(), b"aaa");
    assert_eq!(read(&root, "config/中文 b.toml").unwrap(), b"x = 1");
    // The updater's scripts read this state: their fields, their shapes.
    let saved: Value = serde_json::from_slice(&read(&root, state::STATE).unwrap()).unwrap();
    assert_eq!(saved["packId"], "test-pack");
    assert_eq!(saved["files"].as_array().unwrap().len(), 2);
    assert!(saved["verified"]["mods/a.jar"]["mtime"].is_i64());

    let again = sync(&root, &server.url, &|_| {}).unwrap();
    assert_eq!((again.downloaded, again.skipped), (0, 2));
    assert!(again.notes.is_empty());
}

#[test]
fn an_update_keeps_what_the_player_changed_and_removes_what_the_pack_dropped() {
    let server = Server::start();
    let keep = json!({"preserveLocalChangeGlobs": ["config/**"],
                      "preserveLocalDeletionGlobs": ["config/**"]});
    server.publish(
        "1.0.0",
        &[
            ("mods/old.jar", b"old"),
            ("config/mine.toml", b"pack 1"),
            ("config/gone.toml", b"g"),
        ],
        keep.clone(),
        true,
    );
    let (_dir, root) = instance();
    sync(&root, &server.url, &|_| {}).unwrap();
    std::fs::write(root.join("config/mine.toml"), b"player's").unwrap();
    std::fs::remove_file(root.join("config/gone.toml")).unwrap();
    // A mod the player added stays: the pack never listed it.
    std::fs::write(root.join("mods/own.jar"), b"own").unwrap();

    server.publish(
        "1.1.0",
        &[
            ("mods/new.jar", b"new"),
            ("config/mine.toml", b"pack 2"),
            ("config/gone.toml", b"g"),
        ],
        keep,
        true,
    );
    let report = sync(&root, &server.url, &|_| {}).unwrap();
    assert_eq!(read(&root, "mods/new.jar").unwrap(), b"new");
    assert!(read(&root, "mods/old.jar").is_none(), "dropped by the pack");
    assert_eq!(read(&root, "mods/own.jar").unwrap(), b"own");
    assert_eq!(read(&root, "config/mine.toml").unwrap(), b"player's");
    assert!(
        read(&root, "config/gone.toml").is_none(),
        "the player deleted it"
    );
    assert_eq!(report.conflicts, ["config/mine.toml"]);
    // The removed mod was backed up first.
    let backups = report.backups.unwrap();
    assert_eq!(std::fs::read(backups.join("mods/old.jar")).unwrap(), b"old");
}

#[test]
fn a_file_with_the_wrong_bytes_is_never_installed() {
    let server = Server::start();
    server.publish("1.0.0", &[("mods/a.jar", b"aaa")], json!({}), true);
    let (_dir, root) = instance();
    sync(&root, &server.url, &|_| {}).unwrap();
    // The manifest says new bytes, the server sends others.
    server.publish("1.1.0", &[("mods/a.jar", b"bbb")], json!({}), false);
    server
        .files
        .lock()
        .unwrap()
        .insert("/t/mods/a.jar".into(), b"evil".to_vec());
    let err = sync(&root, &server.url, &|_| {}).unwrap_err();
    assert!(matches!(err, Error::Download { .. }), "{err:?}");
    assert_eq!(read(&root, "mods/a.jar").unwrap(), b"aaa");
    // Nothing half-written is left beside it.
    let left: Vec<_> = std::fs::read_dir(root.join("mods"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(left.len(), 1);
}

#[test]
fn offline_the_packs_own_manifest_checks_what_is_there() {
    let server = Server::start();
    server.publish("1.0.0", &[("mods/a.jar", b"aaa")], json!({}), true);
    let (_dir, root) = instance();
    sync(&root, &server.url, &|_| {}).unwrap();
    let manifest = server.files.lock().unwrap()["/t/server-manifest.json"].clone();
    std::fs::write(root.join("server-manifest.json"), manifest).unwrap();
    let report = sync(&root, "http://127.0.0.1:9/t/server-manifest.json", &|_| {}).unwrap();
    assert!(report.offline);
    assert_eq!(report.skipped, 1);
}

#[test]
fn addresses_come_from_the_instances_files_public_ones_first() {
    let (_dir, root) = instance();
    std::fs::create_dir(root.join("_updater")).unwrap();
    std::fs::write(
        root.join("_updater/UPDATE-URL.txt"),
        "\u{feff}# comment\r\nhttp://192.168.1.5/t/m.json\r\nhttps://u.example/t/m.json\r\n",
    )
    .unwrap();
    let found = addresses(&root, "");
    assert_eq!(found.len(), 2);
    assert_eq!(
        ordered(&found, ""),
        ["https://u.example/t/m.json", "http://192.168.1.5/t/m.json"]
    );
    // An address the launcher keeps wins over the files.
    assert_eq!(addresses(&root, "https://x/m.json"), ["https://x/m.json"]);
}
