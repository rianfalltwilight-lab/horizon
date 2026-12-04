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
    } else if r.downloaded + r.removed == 0 {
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
