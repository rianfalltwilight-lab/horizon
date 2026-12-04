//! `rekindle://` links. A pack's admins put one on a web page or in a chat; a click opens the
//! launcher's "From an update source" with the pack's address filled in. The player still sees the
//! pack and presses Create: a page cannot add a pack by itself.
//!
//! The link: `rekindle://add?url=<address>`, the address percent-encoded; `url` may repeat (a
//! pack's mirrors), up to five.
//!
//! macOS hands a click to the running launcher (`on_open_urls`). Windows and Linux start another
//! launcher with the link as its argument, which posts it and quits when a window is open. Either
//! way the link lands in the inbox, `<launcher data>/links/`, one file per click, and the window
//! that holds `links/window.lock` takes it.
//!
//! Registering the scheme: macOS's `Info.plist` (`CFBundleURLTypes`), Linux's menu entry
//! (`MimeType=x-scheme-handler/rekindle`, [`crate::desktop`]), Windows' `HKCU\Software\Classes\rekindle`
//! ([`register`]).
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const SCHEME: &str = "rekindle";
/// The most addresses one link carries.
const MOST: usize = 5;

/// Whether `arg` is one of our links (any case, as systems may change it).
pub fn is_link(arg: &str) -> bool {
    arg.len() > SCHEME.len()
        && arg[..SCHEME.len()].eq_ignore_ascii_case(SCHEME)
        && arg[SCHEME.len()..].starts_with(':')
}

/// The update addresses a link carries, one per line; None when it is not an `add` link with at
/// least one web address, or carries anything else.
pub fn addresses(link: &str) -> Option<String> {
    if !is_link(link) {
        return None;
    }
    let rest = link[SCHEME.len() + 1..].trim_start_matches('/');
    let (action, query) = rest.split_once('?')?;
    if !action.trim_end_matches('/').eq_ignore_ascii_case("add") {
        return None;
    }
    let mut out = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=')?;
        if key != "url" {
            continue;
        }
        let address = decode(value)?;
        let web = address.starts_with("https://") || address.starts_with("http://");
        if !web || address.contains(char::is_whitespace) || address.len() > 2048 {
            return None;
        }
        if !out.contains(&address) {
            out.push(address);
        }
    }
    (!out.is_empty() && out.len() <= MOST).then(|| out.join("\n"))
}

/// A link that adds `addresses` (one per line): what a pack's admins share.
pub fn link_for(addresses: &str) -> String {
    let query: Vec<String> = addresses
        .lines()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|a| format!("url={}", encode(a)))
        .collect();
    format!("{SCHEME}://add?{}", query.join("&"))
}

fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = text.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The inbox: `links/` in the launcher's data folder.
pub fn inbox() -> PathBuf {
    crate::backend::data_dir().join("links")
}

/// Leaves `addresses` in `inbox` for the window.
pub fn post(inbox: &Path, addresses: &str) -> io::Result<()> {
    fs::create_dir_all(inbox)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!("{stamp:032}-{}", std::process::id());
    // Written beside and renamed, so the window never reads half a link.
    let temp = inbox.join(format!("{name}.tmp"));
    fs::write(&temp, addresses)?;
    fs::rename(&temp, inbox.join(format!("{name}.link")))
}

/// Takes the links waiting in `inbox`, oldest first.
pub fn take(inbox: &Path) -> Vec<String> {
    let mut files: Vec<PathBuf> = fs::read_dir(inbox)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "link"))
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|file| {
            let text = fs::read_to_string(&file).ok();
            let _ = fs::remove_file(&file);
            text.filter(|t| !t.trim().is_empty())
        })
        .collect()
}

/// The window's hold on the inbox: kept while it is open; None when another window has it.
pub fn hold(inbox: &Path) -> Option<fs::File> {
    fs::create_dir_all(inbox).ok()?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(inbox.join("window.lock"))
        .ok()?;
    lock.try_lock().ok().map(|()| lock)
}

/// At start, for a launcher started with a link (Windows, Linux): posts it; returns true when a
/// window is open to take it, so this launcher quits. Otherwise this one opens the window, which
/// takes it. A link that carries no address opens the window and nothing else.
pub fn hand_over(args: &[String]) -> bool {
    let Some(link) = args.iter().skip(1).find(|a| is_link(a)) else {
        return false;
    };
    let inbox = inbox();
    let Some(addresses) = addresses(link) else {
        return hold(&inbox).is_none();
    };
    if post(&inbox, &addresses).is_err() {
        return false;
    }
    hold(&inbox).is_none()
}

/// Windows: makes `rekindle://` start `exe`, under `HKCU\Software\Classes` (no administrator
/// needed). `always`: also over a registration that starts another launcher which is still there;
/// otherwise only when there is none, or the program it starts is gone.
#[cfg(windows)]
pub fn register(exe: &Path, always: bool) -> io::Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let command_key = format!(r"Software\Classes\{SCHEME}\shell\open\command");
    if !always {
        let current: Option<String> = hkcu
            .open_subkey(&command_key)
            .and_then(|k| k.get_value(""))
            .ok();
        let works = current
            .as_deref()
            .and_then(command_program)
            .is_some_and(|p| p.exists());
        if works {
            return Ok(());
        }
    }
    let (key, _) = hkcu.create_subkey(format!(r"Software\Classes\{SCHEME}"))?;
    key.set_value("", &"URL:Rekindle Launcher".to_string())?;
    key.set_value("URL Protocol", &String::new())?;
    let (icon, _) = key.create_subkey("DefaultIcon")?;
    icon.set_value("", &format!("\"{}\",0", exe.display()))?;
    let (command, _) = hkcu.create_subkey(&command_key)?;
    command.set_value("", &format!("\"{}\" \"%1\"", exe.display()))
}

/// Windows uninstall: the scheme goes with the launcher.
#[cfg(windows)]
pub fn unregister() -> io::Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
    match hkcu.delete_subkey_all(format!(r"Software\Classes\{SCHEME}")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The program a registry command starts: its first word, quoted or not.
#[cfg_attr(not(windows), allow(dead_code))]
fn command_program(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => command.split_whitespace().next()?,
    };
    (!program.is_empty()).then(|| PathBuf::from(program))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_carries_its_addresses_and_nothing_else() {
        let one = "https://pack.example/server-manifest.json";
        let mirror = "http://mirror.example/a b/server-manifest.json?x=1&y=2";
        assert_eq!(
            addresses("rekindle://add?url=https%3A%2F%2Fpack.example%2Fserver-manifest.json")
                .as_deref(),
            Some(one)
        );
        // Shared links come back as they went, mirrors included; systems may change the case.
        let link = link_for(&format!("{one}\nhttps://mirror.example/m.json\n"));
        assert_eq!(
            addresses(&link.replacen("rekindle", "Rekindle", 1)).as_deref(),
            Some(format!("{one}\nhttps://mirror.example/m.json").as_str())
        );
        assert_eq!(addresses(&link_for(mirror)), None, "a space");
        assert_eq!(
            addresses("rekindle://add?url=file%3A%2F%2F%2Fetc%2Fpasswd"),
            None
        );
        assert_eq!(
            addresses("rekindle://play?url=https%3A%2F%2Fa.example"),
            None
        );
        assert_eq!(addresses("rekindle://add?other=1"), None);
        assert_eq!(addresses("rekindle://add?url=%ZZ"), None);
        assert_eq!(addresses("https://a.example"), None);
        let six = (0..6)
            .map(|i| format!("https://{i}.example\n"))
            .collect::<String>();
        assert_eq!(addresses(&link_for(&six)), None);
    }

    #[test]
    fn a_posted_link_reaches_the_window_once() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("links");
        post(&inbox, "https://a.example/m.json").unwrap();
        post(&inbox, "https://b.example/m.json").unwrap();
        let window = hold(&inbox).expect("the first window holds the inbox");
        assert!(hold(&inbox).is_none(), "a second launcher sees it held");
        assert_eq!(
            take(&inbox),
            ["https://a.example/m.json", "https://b.example/m.json"]
        );
        assert!(take(&inbox).is_empty());
        drop(window);
        assert!(hold(&inbox).is_some(), "free again once the window closes");
    }

    #[test]
    fn a_registry_command_names_its_program() {
        assert_eq!(
            command_program(r#""C:\Program Files\Rekindle\horizon-launcher.exe" "%1""#),
            Some(PathBuf::from(
                r"C:\Program Files\Rekindle\horizon-launcher.exe"
            ))
        );
        assert_eq!(
            command_program(r"C:\rk\horizon-launcher.exe %1"),
            Some(PathBuf::from(r"C:\rk\horizon-launcher.exe"))
        );
        assert_eq!(command_program("  "), None);
    }
}
