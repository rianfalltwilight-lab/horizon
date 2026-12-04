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
    /// The `Range` headers asked for.
    ranges: Arc<Mutex<Vec<String>>>,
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
        let ranges: Arc<Mutex<Vec<String>>> = Arc::default();
        let asked = ranges.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let mut from = None;
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) <= 2 {
                        break;
                    }
                    if let Some(v) = header.strip_prefix("Range: bytes=") {
                        asked.lock().unwrap().push(v.trim().to_owned());
                        from = v.split('-').next().and_then(|n| n.parse::<usize>().ok());
                    }
                }
                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                let body = served.lock().unwrap().get(&path).cloned();
                let mut out = stream;
                let _ = match body {
                    Some(b) if from.is_some_and(|f| f > 0 && f < b.len()) => {
                        let f = from.unwrap();
                        let _ = write!(
                            out,
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {f}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            b.len() - 1,
                            b.len(),
                            b.len() - f
                        );
                        out.write_all(&b[f..])
                    }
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
        Self { url, files, ranges }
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

#[test]
fn copies_already_there_are_adopted_and_the_pack_deletes_what_it_names() {
    let server = Server::start();
    let (_dir, root) = instance();
    let put = |rel: &str, body: &[u8]| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    put("mods/a-renamed.jar", b"aaa"); // the pack's a.jar under another name
    put("mods/retired-1.0.jar", b"old mod"); // a mod the pack once shipped
    put("mods/mine-old.jar", b"the player's"); // not the pack's: forceDelete skips mods
    put("config/stale.toml", b"gone");
    put("mods/.connector/cache.bin", b"c");
    put("modrinth.index.json", b"{}");
    server.publish(
        "2.0.0",
        &[("mods/a.jar", b"aaa")],
        json!({
            "forceDeleteGlobs": ["config/stale.toml", "mods/*-old.jar"],
            "cleanup": {"retiredOfficialMods": [
                {"path": "mods/retired-1.0.jar", "size": 7, "sha1": sha1_bytes(b"old mod")}]},
        }),
        false, // nothing to download: the pack's file is already here
    );
    let report = sync(&root, &server.url, &|_| {}).unwrap();
    assert_eq!((report.adopted, report.downloaded), (1, 0));
    assert_eq!(read(&root, "mods/a.jar").unwrap(), b"aaa");
    assert!(read(&root, "mods/a-renamed.jar").is_none());
    assert!(read(&root, "mods/retired-1.0.jar").is_none());
    assert!(read(&root, "config/stale.toml").is_none());
    assert_eq!(read(&root, "mods/mine-old.jar").unwrap(), b"the player's");
    assert!(!root.join("mods/.connector").exists());
    assert!(root
        .join("_disabled_launcher_repair/modrinth.index.json")
        .is_file());
    // Everything changed was backed up first.
    let backups = report.backups.unwrap();
    for rel in [
        "mods/a-renamed.jar",
        "mods/retired-1.0.jar",
        "config/stale.toml",
    ] {
        assert!(backups.join(rel).is_file(), "{rel}");
    }
}

#[test]
fn a_cut_download_resumes_and_the_options_and_server_are_set() {
    let server = Server::start();
    let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    server.publish(
        "1.0.0",
        &[
            ("mods/big.jar", &big),
            ("mods/b.jar", b"b"),
            ("mods/c.jar", b"c"),
        ],
        json!({
            "downloadWorkers": 3,
            "playerOptions": {"defaults": {"lang": "zh_cn"}},
            "serverList": {"enabled": true, "name": "复活", "address": "play.example"},
        }),
        true,
    );
    let (_dir, root) = instance();
    // An earlier run got half of it.
    let target = root.join("mods/big.jar");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(
        fetch::part_path(&target, &sha1_bytes(&big)),
        &big[..100_000],
    )
    .unwrap();
    let report = sync(&root, &server.url, &|_| {}).unwrap();
    assert_eq!(report.downloaded, 3);
    assert_eq!(read(&root, "mods/big.jar").unwrap(), big);
    assert_eq!(server.ranges.lock().unwrap().as_slice(), ["100000-"]);
    assert_eq!(read(&root, "options.txt").unwrap(), b"lang:zh_cn\n");
    assert_eq!(
        read(&root, "servers.dat").unwrap(),
        servers::fresh("复活", "play.example")
    );
}

#[test]
fn a_mirror_of_the_same_release_serves_what_the_server_cant() {
    let (home, mirror) = (Server::start(), Server::start());
    let files: &[(&str, &[u8])] = &[("mods/a.jar", b"aaa")];
    mirror.publish("1.0.0", files, json!({}), true);
    home.publish(
        "1.0.0",
        files,
        json!({"mirrorManifestUrls": [mirror.url.clone()]}),
        false,
    );
    let (_dir, root) = instance();
    assert_eq!(sync(&root, &home.url, &|_| {}).unwrap().downloaded, 1);
    assert_eq!(read(&root, "mods/a.jar").unwrap(), b"aaa");
    // A mirror of another release is never used.
    let (_dir, other) = instance();
    mirror.publish("0.9.0", files, json!({}), true);
    assert!(matches!(
        sync(&other, &home.url, &|_| {}),
        Err(Error::Download { .. })
    ));
}

#[test]
fn what_is_fetched_while_playing_installs_at_the_next_start() {
    let server = Server::start();
    server.publish("1.0.0", &[("mods/a.hmod", b"one")], json!({}), true);
    let (_dir, root) = instance();
    sync(&root, &server.url, &|_| {}).unwrap();
    server.publish("1.1.0", &[("mods/a.hmod", b"two")], json!({}), true);
    let ready = prefetch(&root, &server.url).unwrap();
    assert_eq!((ready.files, ready.version.as_str()), (1, "1.1.0"));
    // The game's files are untouched while it runs.
    assert_eq!(read(&root, "mods/a.hmod").unwrap(), b"one");
    // At the next start the server is gone, yet the update is there.
    server.publish("1.1.0", &[("mods/a.hmod", b"two")], json!({}), false);
    let report = sync(&root, &server.url, &|_| {}).unwrap();
    assert_eq!(report.downloaded, 1);
    assert_eq!(read(&root, "mods/a.hmod").unwrap(), b"two");
    assert!(!root.join(".portable-staging").exists());
}

#[test]
fn a_conflict_is_listed_and_the_player_can_take_the_packs_copy() {
    let server = Server::start();
    let rules = json!({"preserveLocalChangeGlobs": ["config/**"]});
    server.publish(
        "1.0.0",
        &[("config/x.toml", b"pack 1")],
        rules.clone(),
        true,
    );
    let (_dir, root) = instance();
    sync(&root, &server.url, &|_| {}).unwrap();
    std::fs::write(root.join("config/x.toml"), b"mine").unwrap();
    server.publish("1.1.0", &[("config/x.toml", b"pack 2")], rules, true);
    assert_eq!(
        check(&root, &server.url).unwrap().conflicts,
        ["config/x.toml"]
    );
    let report = sync_taking(&root, &server.url, &["config/x.toml".into()], &|_| {}).unwrap();
    assert_eq!(read(&root, "config/x.toml").unwrap(), b"pack 2");
    assert_eq!(
        read(&report.backups.unwrap(), "config/x.toml").unwrap(),
        b"mine"
    );
    assert!(check(&root, &server.url).unwrap().conflicts.is_empty());
}

/// Signs what `server` serves as its manifest with `seeds`' keys, as the publisher does.
fn sign_served(server: &Server, seeds: &[u8]) -> Vec<String> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    let mut served = server.files.lock().unwrap();
    let manifest = served["/t/server-manifest.json"].clone();
    let mut message = sign::DOMAIN.to_vec();
    message.extend_from_slice(&manifest);
    let (mut keys, mut signatures) = (Vec::new(), Vec::new());
    for seed in seeds {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[*seed; 32]).unwrap();
        let key = URL_SAFE_NO_PAD.encode(pair.public_key().as_ref());
        signatures
            .push(json!({"key": key, "sig": URL_SAFE_NO_PAD.encode(pair.sign(&message).as_ref())}));
        keys.push(key);
    }
    served.insert(
        format!("/t/signatures/{}.sig", {
            use sha2::Digest;
            fetch::hex(&sha2::Sha256::digest(&manifest))
        }),
        serde_json::to_vec(&json!({"format": 1, "signatures": signatures})).unwrap(),
    );
    keys
}

#[test]
fn a_pack_signed_once_is_refused_unsigned_or_signed_by_a_stranger() {
    let server = Server::start();
    let (_dir, root) = instance();
    server.publish("1", &[("mods/a.jar", b"one")], json!({}), true);
    let owner = sign_served(&server, &[1]);
    let report = sync(&root, &server.url, &|_| {}).unwrap();
    assert_eq!(report.version, "1");
    assert_eq!(
        sign::trusted(&root),
        owner,
        "the first signed release is trusted"
    );

    // Someone between the player and the pack serves their own release, signed or not.
    for seeds in [&[][..], &[9][..]] {
        server.publish("2", &[("mods/a.jar", b"evil")], json!({}), true);
        // A new release has no signatures until someone signs it.
        if !seeds.is_empty() {
            sign_served(&server, seeds);
        }
        assert!(matches!(
            sync(&root, &server.url, &|_| {}),
            Err(Error::Signature(_))
        ));
        assert_eq!(read(&root, "mods/a.jar").as_deref(), Some(&b"one"[..]));
    }

    // The admins change keys: signed by the old and the new, then by the new alone.
    server.publish("2", &[("mods/a.jar", b"two")], json!({}), true);
    let both = sign_served(&server, &[1, 2]);
    sync(&root, &server.url, &|_| {}).unwrap();
    assert_eq!(sign::trusted(&root), both);
    server.publish("3", &[("mods/a.jar", b"three")], json!({}), true);
    sign_served(&server, &[2]);
    assert_eq!(sync(&root, &server.url, &|_| {}).unwrap().version, "3");
}

#[test]
fn a_link_key_must_have_signed_the_pack_before_it_is_added() {
    let server = Server::start();
    server.publish("1", &[("mods/a.jar", b"one")], json!({}), true);
    let owner = sign_served(&server, &[1]);
    let offer = look(&server.url, &owner).unwrap();
    assert_eq!(offer.signed_by, owner);
    let stranger = sign_served(&server, &[9]);
    assert!(matches!(
        look(&server.url, &owner),
        Err(Error::Signature(_))
    ));
    // Without a key from the link, what signed it is what the instance will trust.
    assert_eq!(look(&server.url, &[]).unwrap().signed_by, stranger);
}
