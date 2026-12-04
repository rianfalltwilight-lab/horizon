//! Fetching the manifest and the files, each checked against its SHA-1 before it is used.
use sha1::{Digest, Sha1};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

const AGENT: &str = concat!("RekindleLauncher-PackSync/", env!("CARGO_PKG_VERSION"));
/// A manifest larger than this is not one.
const MANIFEST_MAX: u64 = 64 << 20;
/// A file the manifest gives no size for may be at most this.
const FILE_MAX: u64 = 4 << 30;

/// Agents for the pack's own server (straight there) and for official hosts (through the
/// system's proxy if there is one, as a browser would).
pub struct Net {
    direct: ureq::Agent,
    official: ureq::Agent,
}

impl Default for Net {
    fn default() -> Self {
        Self::new()
    }
}

impl Net {
    pub fn new() -> Self {
        let build = |proxy: bool| {
            ureq::AgentBuilder::new()
                .user_agent(AGENT)
                .timeout_connect(Duration::from_secs(8))
                .timeout_read(Duration::from_secs(30))
                .try_proxy_from_env(proxy)
                .build()
        };
        Self {
            direct: build(false),
            official: build(true),
        }
    }

    /// The manifest at `url`.
    pub fn manifest(&self, url: &str) -> Result<Vec<u8>, String> {
        let response = self.direct.get(url).call().map_err(reason)?;
        let mut body = Vec::new();
        response
            .into_reader()
            .take(MANIFEST_MAX + 1)
            .read_to_end(&mut body)
            .map_err(|e| e.to_string())?;
        if body.len() as u64 > MANIFEST_MAX {
            return Err("too large".into());
        }
        Ok(body)
    }

    /// Downloads `url` to `part`, refused unless its bytes are `size` long (when known) with SHA-1
    /// `sha1`. `official`: from an official host rather than the pack's server.
    pub fn download(
        &self,
        url: &str,
        official: bool,
        part: &Path,
        sha1: &str,
        size: Option<u64>,
    ) -> Result<(), String> {
        let agent = if official {
            &self.official
        } else {
            &self.direct
        };
        let response = agent.get(url).call().map_err(reason)?;
        let cap = size.unwrap_or(FILE_MAX);
        let mut out = std::fs::File::create(part).map_err(|e| e.to_string())?;
        let mut hash = Sha1::new();
        let mut read = response.into_reader().take(cap + 1);
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            let n = read.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > cap {
                return Err("larger than the manifest says".into());
            }
            hash.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        out.sync_all().map_err(|e| e.to_string())?;
        if size.is_some_and(|s| s != total) {
            return Err("incomplete download".into());
        }
        if hex(&hash.finalize()) != sha1 {
            return Err("its SHA-1 isn't the manifest's".into());
        }
        Ok(())
    }
}

fn reason(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("HTTP {code}"),
        ureq::Error::Transport(t) => t.to_string(),
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `base` (ending in `/`) with `rel`'s segments percent-encoded, as Python's `quote` does.
pub fn url_for(base: &str, rel: &str) -> String {
    let encoded: Vec<String> = rel
        .split('/')
        .map(|part| {
            part.bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                        (b as char).to_string()
                    }
                    _ => format!("%{b:02X}"),
                })
                .collect()
        })
        .collect();
    format!("{base}{}", encoded.join("/"))
}

/// `url` with its first path segment (the access token) hidden, for messages a player may share.
pub fn mask(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_owned();
    };
    let after = &url[scheme_end + 3..];
    let Some(host_end) = after.find('/') else {
        return url.to_owned();
    };
    let path = &after[host_end + 1..];
    match path.find('/') {
        Some(seg_end) => format!(
            "{}{}/***{}",
            &url[..scheme_end + 3],
            &after[..host_end],
            &path[seg_end..]
        ),
        None => url.to_owned(),
    }
}

/// Whether `url`'s host is this machine or a private network's.
pub fn is_private(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = if let Some(v6) = host.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default()
    };
    let host = host.to_lowercase();
    if matches!(host.as_str(), "" | "localhost" | "127.0.0.1" | "::1") {
        return true;
    }
    let parts: Vec<u8> = host.split('.').filter_map(|p| p.parse().ok()).collect();
    parts.len() == 4
        && host.split('.').count() == 4
        && matches!(
            (parts[0], parts[1]),
            (127, _) | (10, _) | (192, 168) | (172, 16..=31)
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_encoded_and_masked_as_the_updater_does() {
        assert_eq!(
            url_for("http://h/t/", "mods/a b+中.jar"),
            "http://h/t/mods/a%20b%2B%E4%B8%AD.jar"
        );
        assert_eq!(
            mask("https://u.example/SECRET/server-manifest.json"),
            "https://u.example/***/server-manifest.json"
        );
        assert!(is_private("http://192.168.1.2:8080/x"));
        assert!(!is_private("https://u.example/x"));
    }
}
