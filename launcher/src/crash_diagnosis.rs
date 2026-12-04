//! Why the game most likely crashed, and what the player can do about it, read from its crash
//! report (or, without one, the end of its log): Rekindle Launcher's take on PCL2's crash
//! analysis. Each rule looks for what the game or its graphics driver writes for one cause; the
//! first that matches, most specific first, is the answer. None when nothing is recognised: the
//! notice then only offers the report.
use crate::i18n::{tr, trf};

/// A likely cause and the way out, both in the player's language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnosis {
    pub cause: String,
    pub advice: String,
}

fn found(cause: impl Into<String>, advice: impl Into<String>) -> Option<Diagnosis> {
    Some(Diagnosis {
        cause: cause.into(),
        advice: advice.into(),
    })
}

/// The cause `text` (a crash report or a log's last lines) points to, if any.
pub fn diagnose(text: &str) -> Option<Diagnosis> {
    let low = text.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| low.contains(n));

    // The game names the native (Rust) mod whose hook was running: `in native mod <id>, hook <h>`.
    if let Some(id) = text.lines().find_map(|l| {
        l.trim()
            .strip_prefix("in native mod ")
            .and_then(|rest| rest.split(',').next())
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }) {
        return found(
            trf("The Rust mod {mod} crashed the game.", &[("mod", id)]),
            tr("Turn it off on the Mods page, or update it, then start the game again. If it keeps happening, tell the mod's author and send them the crash report."),
        );
    }
    if has(&["description: ram limit reached"]) {
        return found(
            tr("The game went over the memory limit set for it."),
            tr("Raise the memory limit in the instance's settings, or lower the render distance."),
        );
    }
    if has(&["description: watching server", "(watching server)"]) {
        return found(
            tr("The game's world stopped responding and was ended."),
            tr("A mod or a damaged world can freeze it. Start without your newest mods; if it only happens in one world, back that world up and try another."),
        );
    }
    if has(&["no graphics driver with vulkan"]) {
        return found(
            tr("No usable graphics driver was found."),
            tr("Install the newest driver from your graphics card's maker (NVIDIA, AMD or Intel), then restart the computer."),
        );
    }
    if has(&[
        "no space left on device",
        "os error 28)",
        "os error 112)",
        "not enough space on the disk",
    ]) {
        return found(
            tr("The disk is full."),
            tr("Free some space on the drive the game is on, then start it again."),
        );
    }
    if has(&["permission denied", "os error 13)", "access is denied"]) {
        return found(
            tr("The game wasn't allowed to read or write one of its files."),
            tr("Antivirus software or a read-only folder can cause this. Allow the game in your antivirus, or move the game folder to one your account owns."),
        );
    }
    if has(&[
        "outofdevicememory",
        "out of device memory",
        "not enough memory left",
        "error_out_of_device_memory",
    ]) {
        return found(
            tr("The graphics card ran out of memory."),
            tr("Lower the render distance, and turn off the shader pack or high-resolution resource packs."),
        );
    }
    if has(&[
        "memory allocation of",
        "out of memory",
        "cannot allocate memory",
    ]) {
        return found(
            tr("The computer ran out of memory."),
            tr("Close other programs, lower the render distance, or remove large resource packs."),
        );
    }
    if has(&[
        "device lost",
        "devicelost",
        "device is lost",
        "device_removed",
        "device_hung",
        "error_device_lost",
    ]) {
        return found(
            tr("The graphics driver stopped responding."),
            tr("Update your graphics driver. If it keeps happening, switch the graphics API in Video Settings."),
        );
    }
    if has(&["shader pack", "shaderpack", "shaderpacks"]) {
        return found(
            tr("The shader pack failed."),
            tr("Turn off the shader pack in Video Settings, or update it to a version made for Horizon."),
        );
    }
    if has(&["level.dat", "region file", ".mca", "nbt"])
        && has(&[
            "corrupt",
            "invalid",
            "unexpected end",
            "failed to read",
            "malformed",
        ])
    {
        return found(
            tr("A world file looks damaged."),
            tr("Open another world to check. Restore the damaged one from a backup on the Worlds page."),
        );
    }
    if has(&[".local/horizon-client", ".local\\horizon-client"])
        && has(&["no such file", "os error 2)", "cannot find the file"])
    {
        return found(
            tr("Some of the game's files are missing."),
            tr("Prepare the version again from its Play page: it rebuilds the files from your Minecraft install."),
        );
    }
    if has(&["wgpu error", "validation error"]) {
        return found(
            tr("The graphics driver refused something the game asked of it."),
            tr("Update your graphics driver. If it keeps happening, switch the graphics API in Video Settings."),
        );
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A report as the game writes it (`horizon-client-render/src/crash.rs`), around `error`.
    fn report(description: &str, error: &str) -> String {
        format!(
            "---- Horizon Crash Report ----\n// Details below.\n\nTime: 2026-12-04 20:00:00\nDescription: {description}\n\n{error}\n\tat horizon_client::game::frame\n\n-- System Details --\nDetails:\n\tMemory: 16 GB\n"
        )
    }

    fn cause(text: &str) -> Option<String> {
        diagnose(text).map(|d| d.cause)
    }

    #[test]
    fn a_native_mod_in_the_report_is_named() {
        let text = report(
            "Unexpected error",
            "panicked at src/lib.rs:4:9:\nindex out of bounds\nin native mod rekindle_tweaks, hook tick, part 2",
        );
        assert_eq!(
            cause(&text).as_deref(),
            Some("The Rust mod rekindle_tweaks crashed the game.")
        );
    }

    #[test]
    fn each_cause_is_told_apart() {
        let cases = [
            (report("RAM limit reached", "over 4096 MB"), "The game went over the memory limit set for it."),
            (report("Watching Server", "no tick for 60 s (Watching Server)"), "The game's world stopped responding and was ended."),
            (report("Unexpected error", "No graphics driver with Vulkan, DirectX 12 or OpenGL found"), "No usable graphics driver was found."),
            (report("Unexpected error", "failed to write region: No space left on device (os error 28)"), "The disk is full."),
            (report("Unexpected error", "Access is denied. (os error 5)"), "The game wasn't allowed to read or write one of its files."),
            (report("Unexpected error", "wgpu error: OutOfDeviceMemory"), "The graphics card ran out of memory."),
            (report("Unexpected error", "memory allocation of 268435456 bytes failed"), "The computer ran out of memory."),
            (report("Unexpected error", "wgpu error: Parent device is lost"), "The graphics driver stopped responding."),
            (report("Unexpected error", "the shader pack's gbuffers_terrain didn't compile"), "The shader pack failed."),
            (report("Unexpected error", "failed to read level.dat: unexpected end of file"), "A world file looks damaged."),
            (report("Unexpected error", "/home/p/.local/horizon-client/26.3/assets/x.json: No such file or directory (os error 2)"), "Some of the game's files are missing."),
            (report("Unexpected error", "wgpu error: Validation Error"), "The graphics driver refused something the game asked of it."),
        ];
        for (text, expected) in cases {
            assert_eq!(cause(&text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn the_device_lost_by_running_out_of_memory_is_memory() {
        // Most specific first: a lost device that names its reason is that reason.
        let text = report(
            "Unexpected error",
            "wgpu error: Device lost: Not enough memory left",
        );
        assert_eq!(
            cause(&text).as_deref(),
            Some("The graphics card ran out of memory.")
        );
    }

    #[test]
    fn an_unknown_panic_is_not_guessed() {
        assert_eq!(
            diagnose(&report(
                "Unexpected error",
                "panicked at src/game.rs:10:5:\nboom"
            )),
            None
        );
    }
}
