//! A Horizon instance's pack updates (`rekindle_pack_sync`): before each start, and from the
//! command line, its files are brought in step with the pack update source it follows (a
//! `server-manifest.json`, the format the SCEX player updater publishes). Offline, the start
//! goes on with what is there; any other failure stops it, so a half-updated pack never joins
//! its server. Java instances keep their packs up to date with the updater's own scripts.
use crate::i18n::{tr, trf};
use crate::instances::{Instance, Kind};
use rekindle_pack_sync::{Error, Progress, Report};

/// The addresses `instance` keeps in its settings, one per line ("" when none).
pub fn configured(instance: &Instance) -> String {
    crate::instances::pack_source(&instance.id)
}

/// Whether `instance` can follow a pack source: a Horizon instance the player owns (the game's
/// home or one made in the launcher), not a Java one or a pack another system keeps.
pub fn can_follow(instance: &Instance) -> bool {
    instance.java.is_none() && matches!(instance.kind, Kind::Default | Kind::Own)
}

/// Whether `instance` follows a pack source: an address in its settings, or an address file in
/// its folder.
pub fn follows(instance: &Instance) -> bool {
    can_follow(instance)
        && !rekindle_pack_sync::addresses(&instance.home, &configured(instance)).is_empty()
}

/// What a sync stopped on, for the player.
pub fn describe(e: &Error) -> String {
    match e {
        Error::NoSource => tr("This instance has no pack update address.").to_string(),
        Error::Unreachable { tried, reason } => trf(
            "No pack update address answered ({count} tried). {reason}",
            &[("count", &tried.to_string()), ("reason", reason)],
        ),
        Error::BadManifest(why) => trf(
            "The pack's update list is invalid, so nothing was changed: {why}. Ask the pack's admins.",
            &[("why", why)],
        ),
        Error::UnsafePath(path) => trf(
            "The pack wants to write {path}, outside the instance or through a link. Nothing was written there.",
            &[("path", path)],
        ),
        Error::Busy => {
            tr("Another update of this instance is running (the pack's own updater?). Wait for it, then press Play again.")
                .to_string()
        }
        Error::State(why) => trf(
            "The record of the last pack update can't be read ({why}). Nothing was changed, so files you deleted aren't restored by mistake.",
            &[("why", why)],
        ),
        Error::Download { path, reason } => trf(
            "{path} could not be downloaded ({reason}). The files already there are unchanged.",
            &[("path", path), ("reason", reason)],
        ),
        Error::Io(path, why) => trf(
            "{path} could not be written ({why}). If the game or another program has it open, close it and try again.",
            &[("path", path), ("why", why)],
        ),
        Error::Signature(address) => trf(
            "The pack's update list from {address} isn't signed by the pack's admins: it may have been changed on the way. Nothing was updated and your files are unchanged. Ask the pack's admins.",
            &[("address", address)],
        ),
    }
}

/// What a finished sync says: one line, then this version's notes.
pub fn summary(r: &Report) -> Vec<String> {
    let name = if r.pack_name.is_empty() {
        tr("The pack").to_string()
    } else {
        r.pack_name.clone()
    };
    let mut lines = vec![if r.offline {
        trf(
            "{pack}: its update source didn't answer; the files were checked against the pack's own list.",
            &[("pack", &name)],
        )
    } else if r.downloaded + r.removed + r.adopted == 0 {
        trf(
            "{pack} {version} is up to date.",
            &[("pack", &name), ("version", &r.version)],
        )
    } else {
        trf(
            "{pack} updated to {version}: {downloaded} files downloaded, {removed} removed.",
            &[
                ("pack", &name),
                ("version", &r.version),
                ("downloaded", &r.downloaded.to_string()),
                ("removed", &r.removed.to_string()),
            ],
        )
    }];
    if r.adopted > 0 {
        lines.push(trf(
            "{count} files were already in the instance under other names, so they weren't downloaded again.",
            &[("count", &r.adopted.to_string())],
        ));
    }
    if r.set_aside > 0 {
        lines.push(trf(
            "{count} duplicate mods were moved to _disabled_mod_duplicates, so one copy of each loads.",
            &[("count", &r.set_aside.to_string())],
        ));
    }
    if let Some(address) = &r.add_server {
        lines.push(trf(
            "The server list couldn't be changed: add {address} under Multiplayer yourself.",
            &[("address", address)],
        ));
    }
    lines.extend(r.notes.iter().map(|n| format!("· {n}")));
    if !r.conflicts.is_empty() {
        lines.push(trf(
            "Kept your changes to {files}, though the pack changed them too. To take the pack's, open the instance's settings, Pack updates.",
            &[("files", &r.conflicts.join(", "))],
        ));
    }
    lines
}

/// What the instance settings' pack panel asked for, answered.
#[derive(Debug, Clone)]
pub enum Answer {
    Checked(Result<rekindle_pack_sync::Available, String>),
    /// A step of the update under way.
    Step(String),
    /// The update ended: what it did, or why it stopped.
    Updated(Result<Vec<String>, String>),
}

/// Syncs `instance`'s pack, saying each step through `say`. Ok(None): it follows no source.
/// An unreachable source is Ok too, with the reason said: the game starts with what is there.
pub fn sync(instance: &Instance, say: &dyn Fn(String)) -> Result<Option<Report>, String> {
    sync_taking(instance, &[], say)
}

/// [`sync`], taking the pack's copy of each of `take` over the player's (backed up first).
pub fn sync_taking(
    instance: &Instance,
    take: &[String],
    say: &dyn Fn(String),
) -> Result<Option<Report>, String> {
    if !follows(instance) {
        return Ok(None);
    }
    let configured = configured(instance);
    let progress = |p: Progress| {
        say(match p {
            Progress::Fetching => tr("Checking the pack for updates…").to_string(),
            Progress::Checking => tr("Comparing the pack's files…").to_string(),
            Progress::Downloading { done, total, path } => trf(
                "Updating the pack ({done}/{total}): {file}",
                &[
                    ("done", &(done + 1).to_string()),
                    ("total", &total.to_string()),
                    ("file", path.rsplit('/').next().unwrap_or(&path)),
                ],
            ),
        })
    };
    match rekindle_pack_sync::sync_taking(&instance.home, &configured, take, &progress) {
        Ok(report) => Ok(Some(report)),
        Err(e @ Error::Unreachable { .. }) => {
            say(describe(&e));
            Ok(None)
        }
        Err(e) => Err(describe(&e)),
    }
}

/// What the source at `addresses` offers: checked before a new instance follows it, so a
/// mistyped address is said at once. `keys`: a link's, one of which must have signed it. Ok: the
/// pack's name, and the keys that signed it (what the new instance trusts, [`trust`]).
pub fn look(addresses: &str, keys: &[String]) -> Result<(String, Vec<String>), String> {
    let offer = rekindle_pack_sync::look(addresses, keys).map_err(|e| describe(&e))?;
    let name = if offer.pack_name.is_empty() {
        tr("Pack").to_string()
    } else {
        offer.pack_name
    };
    Ok((name, offer.signed_by))
}

/// Makes `instance` trust only `keys` to sign its pack: none, and it trusts whatever signs the
/// next release it fetches ([`rekindle_pack_sync::sign`]).
pub fn trust(instance: &Instance, keys: &[String]) -> Result<(), String> {
    let file = instance.home.join(rekindle_pack_sync::sign::KEYS);
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("{}: {e}", file.display()))
        }
        _ => {}
    }
    if keys.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(&instance.home).map_err(|e| e.to_string())?;
    rekindle_pack_sync::sign::trust(&instance.home, keys)
        .map_err(|e| format!("{}: {e}", file.display()))
}

/// The update address `file` gives, if it is one: a text file of web addresses (one per line,
/// `#` notes allowed), or a `server-manifest.json` naming its own (`updateUrl`).
pub fn address_in(file: &std::path::Path) -> Option<String> {
    let name = file.file_name()?.to_string_lossy().to_lowercase();
    let small = std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() <= 64 * 1024);
    if !small {
        return None;
    }
    let web = |l: &str| {
        (l.starts_with("https://") || l.starts_with("http://")) && !l.contains(char::is_whitespace)
    };
    if name.ends_with(".txt") {
        let text = std::fs::read_to_string(file).ok()?;
        let lines: Vec<&str> = text
            .trim_start_matches('\u{feff}')
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        return (!lines.is_empty() && lines.iter().all(|l| web(l))).then(|| lines.join("\n"));
    }
    if name == "server-manifest.json" {
        let text = std::fs::read_to_string(file).ok()?;
        let manifest: serde_json::Value =
            serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
        return manifest["updateUrl"]
            .as_str()
            .map(str::trim)
            .filter(|u| web(u))
            .map(str::to_owned);
    }
    None
}

/// The instance already following `addresses` (any of its lines, any case), if one does.
pub fn following(addresses: &str) -> Option<Instance> {
    let wanted: Vec<String> = addresses
        .lines()
        .map(|l| l.trim().to_lowercase())
        .filter(|l| !l.is_empty())
        .collect();
    crate::instances::list()
        .into_iter()
        .filter(can_follow)
        .find(|i| {
            configured(i)
                .lines()
                .any(|l| wanted.contains(&l.trim().to_lowercase()))
        })
}

/// `name`, or the first of "name 2", "name 3"… no instance has yet.
pub fn free_name(name: &str) -> String {
    let taken: Vec<String> = crate::instances::list()
        .iter()
        .map(|i| i.name.to_lowercase())
        .collect();
    std::iter::once(name.to_string())
        .chain((2..).map(|n| format!("{name} {n}")))
        .find(|n| !taken.contains(&n.to_lowercase()))
        .expect("a free name")
}

/// A new Horizon instance following `addresses`: checked first, named after the pack (or
/// `name`). Err when the address doesn't answer, or an instance follows it already (named).
pub fn create(addresses: &str, keys: &[String], name: Option<&str>) -> Result<Instance, String> {
    if let Some(existing) = following(addresses) {
        return Err(trf(
            "{instance} already follows this pack: select it and press Play.",
            &[("instance", &existing.name)],
        ));
    }
    let (pack, signers) = look(addresses, keys)?;
    let made = crate::instances::create(&free_name(name.unwrap_or(&pack)), None)?;
    let made = set_source(&made.id, addresses)?;
    trust(&made, &signers)?;
    Ok(made)
}

/// Makes the Horizon instance `instance` follow `addresses` ("" stops it following any). A new
/// address trusts no key until its pack signs a release ([`trust`]).
pub fn set_source(instance: &str, addresses: &str) -> Result<Instance, String> {
    let before = crate::instances::pack_source(instance);
    let made = crate::instances::edit(instance, |m| m.pack_source = addresses.trim().to_string())?;
    if before.trim() != addresses.trim() {
        trust(&made, &[])?;
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_dropped_address_file_or_manifest_gives_the_address() {
        let dir = tempfile::tempdir().unwrap();
        let put = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let urls = put(
            "UPDATE-URL.txt",
            "\u{feff}# 复活\nhttps://a.example/t/server-manifest.json\n\nhttp://192.168.1.2/m.json\n",
        );
        assert_eq!(
            super::address_in(&urls).as_deref(),
            Some("https://a.example/t/server-manifest.json\nhttp://192.168.1.2/m.json")
        );
        let manifest = put(
            "server-manifest.json",
            r#"{"format": 2, "updateUrl": "https://a.example/t/server-manifest.json"}"#,
        );
        assert_eq!(
            super::address_in(&manifest).as_deref(),
            Some("https://a.example/t/server-manifest.json")
        );
        // Any other text file is not an address.
        assert_eq!(super::address_in(&put("notes.txt", "hello\n")), None);
    }
}
