//! A Java instance's pack updates (`rekindle_pack_sync`): before each start, and from the command
//! line, its files are brought in step with the SCEX player updater source it follows. Offline,
//! the start goes on with what is there; any other failure stops it, so a half-updated pack
//! never joins its server.
use crate::i18n::{tr, trf};
use crate::instances::Instance;
use rekindle_pack_sync::{Error, Progress, Report};

/// Whether `instance` follows a pack source: an address in its settings, or an address file in
/// its folder.
pub fn follows(instance: &Instance) -> bool {
    let configured = instance
        .java
        .as_ref()
        .map_or("", |j| j.pack_source.as_str());
    instance.java.is_some() && !rekindle_pack_sync::addresses(&instance.home, configured).is_empty()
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
            "Kept your changes to {files}, though the pack changed them too. Delete one and update again to take the pack's.",
            &[("files", &r.conflicts.join(", "))],
        ));
    }
    lines
}

/// Syncs `instance`'s pack, saying each step through `say`. Ok(None): it follows no source.
/// An unreachable source is Ok too, with the reason said: the game starts with what is there.
pub fn sync(instance: &Instance, say: &dyn Fn(String)) -> Result<Option<Report>, String> {
    if !follows(instance) {
        return Ok(None);
    }
    let configured = instance
        .java
        .as_ref()
        .map_or("", |j| j.pack_source.as_str());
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
    match rekindle_pack_sync::sync(&instance.home, configured, &progress) {
        Ok(report) => Ok(Some(report)),
        Err(e @ Error::Unreachable { .. }) => {
            say(describe(&e));
            Ok(None)
        }
        Err(e) => Err(describe(&e)),
    }
}

/// A new Java instance following the source at `addresses`: the Minecraft version and loader
/// its manifest names, called `name` (none: the pack's name). Its files come with the first
/// sync, which Play runs.
pub fn create(addresses: &str, name: Option<&str>) -> Result<Instance, String> {
    let offer = rekindle_pack_sync::look(addresses).map_err(|e| describe(&e))?;
    if offer.minecraft.is_empty() {
        return Err(
            tr("The pack's update list doesn't say which Minecraft version it plays. Make the instance yourself, then add the address in its settings.")
                .to_string(),
        );
    }
    let versions = crate::minecraft_versions::load()?;
    let minecraft = versions.find(&offer.minecraft)?.id.clone();
    let loader = offer
        .loader
        .as_ref()
        .map(|(kind, version)| {
            crate::loaders::choose(
                kind,
                &minecraft,
                Some(version).filter(|v| !v.is_empty()).map(String::as_str),
            )
        })
        .transpose()?;
    let name = name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if offer.pack_name.is_empty() {
                tr("Pack").to_string()
            } else {
                offer.pack_name.clone()
            }
        });
    let made = crate::instances::create_java(&name, &minecraft)?;
    crate::instances::edit(&made.id, |m| {
        let java = m.java.get_or_insert_with(Default::default);
        java.loader = loader;
        java.pack_source = addresses.trim().to_string();
    })
}

/// The update addresses of the SCEX updater around another launcher's game folder: in it, or up
/// to three folders above (a portable pack keeps `_updater/` beside `.minecraft`, while the game
/// folder is `.minecraft/versions/<name>`). "" when there are none.
pub fn found_near(game: &std::path::Path) -> String {
    game.ancestors()
        .take(4)
        .map(|dir| rekindle_pack_sync::addresses(dir, ""))
        .find(|found| !found.is_empty())
        .map(|found| found.join("\n"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_portable_packs_address_is_found_above_its_game_folder() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join(".minecraft/versions/Pack");
        std::fs::create_dir_all(&game).unwrap();
        assert_eq!(super::found_near(&game), "");
        std::fs::create_dir_all(dir.path().join("_updater")).unwrap();
        std::fs::write(
            dir.path().join("_updater/UPDATE-URL.txt"),
            "\u{feff}https://a.example/t/server-manifest.json\n# note\nhttp://192.168.1.2/m.json\n",
        )
        .unwrap();
        assert_eq!(
            super::found_near(&game),
            "https://a.example/t/server-manifest.json\nhttp://192.168.1.2/m.json"
        );
    }
}
