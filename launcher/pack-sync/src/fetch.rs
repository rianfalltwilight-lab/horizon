//! Fetching the manifest and the files, each checked against its SHA-1 before it is used.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

    /// The signatures of `manifest`, fetched from `url` ([`crate::sign`]); None when the server
    /// has none (404, 403, 410).
    pub fn signature(&self, url: &str, manifest: &[u8]) -> Result<Option<Vec<u8>>, String> {
        match self.direct.get(&crate::sign::sig_url(url, manifest)).call() {
            Ok(response) => {
                let mut body = Vec::new();
                response
                    .into_reader()
                    .take(64 << 10)
                    .read_to_end(&mut body)
                    .map_err(|e| e.to_string())?;
                Ok(Some(body))
            }
            Err(ureq::Error::Status(403 | 404 | 410, _)) => Ok(None),
            Err(e) => Err(reason(e)),
        }
    }

    /// Downloads `url` to `part`, refused unless its bytes are `size` long (when known) with SHA-1
    /// `sha1`. `official`: from an official host rather than the pack's server. A part already
    /// there is resumed (`Range`); one cut short by the network stays for the next try.
    pub fn download(
        &self,
        url: &str,
        official: bool,
        part: &Path,
        sha1: &str,
        size: Option<u64>,
        how: Try,
    ) -> Result<(), Failure> {
        if part.is_file() && crate::sha1_file(part).is_ok_and(|h| h == sha1) {
            return Ok(());
        }
        let agent = if official {
            &self.official
        } else {
            &self.direct
        };
        let cap = size.unwrap_or(FILE_MAX);
        let (mut attempt, mut busy, mut restarted) = (0, 0, false);
        loop {
            let mut offset = std::fs::metadata(part).map_or(0, |m| m.len());
            if offset >= cap {
                let _ = std::fs::remove_file(part);
                offset = 0;
            }
            let mut request = agent.get(url).set("Accept-Encoding", "identity");
            if offset > 0 {
                request = request.set("Range", &format!("bytes={offset}-"));
            }
            let outcome = match request.call() {
                Ok(response) => receive(response, part, offset, cap, how),
                Err(ureq::Error::Status(code, response)) => Err(Step::Status(
                    code,
                    response
                        .header("Retry-After")
                        .and_then(|v| v.trim().parse().ok()),
                )),
                Err(e) => Err(Step::Net(reason(e))),
            };
            let wait = match outcome {
                Ok(()) => break,
                Err(Step::Local(e)) => return Err(Failure::Local(e)),
                Err(Step::Restart) | Err(Step::Status(416, _)) if offset > 0 && !restarted => {
                    let _ = std::fs::remove_file(part);
                    restarted = true;
                    continue;
                }
                Err(Step::Restart) => {
                    let _ = std::fs::remove_file(part);
                    return Err(Failure::Net("the server's resume range is invalid".into()));
                }
                Err(Step::Status(code, after))
                    if how.backoff && BUSY.contains(&code) && busy < 5 =>
                {
                    let delay = (1.5 * 2f64.powi(busy)).max(after.unwrap_or(0.)).min(30.);
                    busy += 1;
                    delay * (1. + jitter() * 0.25)
                }
                Err(e) if attempt < how.retries => {
                    let _ = e;
                    attempt += 1;
                    2.
                }
                Err(Step::Status(code, _)) => return Err(Failure::Net(format!("HTTP {code}"))),
                Err(Step::Net(e)) => return Err(Failure::Net(e)),
            };
            std::thread::sleep(Duration::from_secs_f64(wait));
        }
        let got = std::fs::metadata(part).map_or(0, |m| m.len());
        if size.is_some_and(|s| s != got) || crate::sha1_file(part).ok().as_deref() != Some(sha1) {
            let _ = std::fs::remove_file(part);
            return Err(Failure::Net("its SHA-1 isn't the manifest's".into()));
        }
        Ok(())
    }

    /// Bytes per second `url` gives in its first 128 KiB (at most 3 s), 0 if it fails.
    pub fn sample(&self, url: &str) -> f64 {
        let started = Instant::now();
        let Ok(response) = self
            .direct
            .get(url)
            .timeout(Duration::from_secs(3))
            .set("Range", "bytes=0-131071")
            .call()
        else {
            return 0.;
        };
        let mut reader = response.into_reader().take(128 * 1024);
        let mut buf = [0u8; 16 * 1024];
        let mut got = 0usize;
        while started.elapsed() < Duration::from_secs(3) {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        got as f64 / started.elapsed().as_secs_f64().max(0.001)
    }
}

/// How hard to try one address for one file.
#[derive(Debug, Clone, Copy, Default)]
pub struct Try {
    /// Further tries after a network failure.
    pub retries: u32,
    /// Wait and try again while the server says it is busy (429, 5xx).
    pub backoff: bool,
    /// Give up on a source slower than this (bytes a second), checked every `every` seconds.
    pub min_rate: u64,
    pub every: u64,
}

impl Try {
    /// An official host: one try, and too slow (under 128 KiB/s after 8 s) means the next source.
    pub const OFFICIAL: Try = Try {
        retries: 0,
        backoff: false,
        min_rate: 128 * 1024,
        every: 8,
    };
    /// The pack's server when it is the only one: patient.
    pub const HOME: Try = Try {
        retries: 1,
        backoff: true,
        min_rate: 0,
        every: 0,
    };
    /// One of several servers of the pack: under 64 KiB/s means the next.
    pub const MIRROR: Try = Try {
        retries: 0,
        backoff: true,
        min_rate: 64 * 1024,
        every: 10,
    };
}

/// Why a download failed: this source (another may work) or this computer (none will).
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    Net(String),
    Local(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Net(e) | Failure::Local(e) => f.write_str(e),
        }
    }
}

const BUSY: [u16; 5] = [429, 500, 502, 503, 504];

enum Step {
    Net(String),
    Local(String),
    Status(u16, Option<f64>),
    /// The server answered a resume with a range that isn't the one asked for.
    Restart,
}

fn jitter() -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    f64::from(nanos % 1000) / 1000.
}

/// Writes `response` into `part`: appended after `offset` when it is the asked-for range.
fn receive(
    response: ureq::Response,
    part: &Path,
    offset: u64,
    cap: u64,
    how: Try,
) -> Result<(), Step> {
    let local = |e: std::io::Error| Step::Local(e.to_string());
    let (start, total) = match response.status() {
        206 => {
            let range = response.header("Content-Range").unwrap_or_default();
            let numbers: Vec<u64> = range
                .strip_prefix("bytes ")
                .unwrap_or_default()
                .split(['-', '/'])
                .map(|n| n.parse().unwrap_or(u64::MAX))
                .collect();
            match numbers[..] {
                [a, b, t] if a == offset && b >= a && t > b && t != u64::MAX => (offset, Some(t)),
                _ => return Err(Step::Restart),
            }
        }
        200 => (0, None),
        code => return Err(Step::Status(code, None)),
    };
    if total.is_some_and(|t| t > cap) {
        return Err(Step::Net("larger than the manifest says".into()));
    }
    let length: Option<u64> = response
        .header("Content-Length")
        .and_then(|v| v.parse().ok());
    let mut out = if start > 0 {
        std::fs::OpenOptions::new()
            .append(true)
            .open(part)
            .map_err(local)?
    } else {
        std::fs::File::create(part).map_err(local)?
    };
    let mut read = response.into_reader().take(cap - start + 1);
    let mut buf = vec![0u8; 256 * 1024];
    let mut got = 0u64;
    let started = Instant::now();
    let mut next_check = how.every as f64;
    loop {
        let n = read.read(&mut buf).map_err(|e| Step::Net(e.to_string()))?;
        if n == 0 {
            break;
        }
        got += n as u64;
        if start + got > cap {
            drop(out);
            let _ = std::fs::remove_file(part);
            return Err(Step::Net("larger than the manifest says".into()));
        }
        out.write_all(&buf[..n]).map_err(local)?;
        if how.min_rate > 0 {
            let elapsed = started.elapsed().as_secs_f64();
            if elapsed >= next_check {
                if (got as f64) < how.min_rate as f64 * elapsed {
                    return Err(Step::Net("too slow".into()));
                }
                next_check = elapsed + (how.every as f64).max(1.);
            }
        }
    }
    out.sync_all().map_err(local)?;
    if length.is_some_and(|l| l != got) || total.is_some_and(|t| t != start + got) {
        return Err(Step::Net("incomplete download".into()));
    }
    Ok(())
}

/// Where `target`'s download with SHA-1 `sha1` is kept until it is whole: the updater's name for
/// it, so either can resume the other's.
pub fn part_path(target: &Path, sha1: &str) -> PathBuf {
    let folder = target.parent().unwrap_or(Path::new("."));
    folder.join(format!(
        ".portable-part-{}-{}.tmp",
        sha1.to_lowercase(),
        name_suffix(target)
    ))
}

fn name_suffix(target: &Path) -> String {
    use sha2::{Digest as _, Sha256};
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    hex(&Sha256::digest(name.as_bytes()))[..16].to_owned()
}

/// Removes parts of earlier versions of `target`.
pub fn clear_old_parts(target: &Path, sha1: &str) {
    let current = part_path(target, sha1);
    let suffix = format!("-{}.tmp", name_suffix(target));
    let Some(folder) = target.parent() else {
        return;
    };
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let hash = name
            .strip_prefix(".portable-part-")
            .and_then(|r| r.strip_suffix(&suffix));
        if hash.is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            && entry.path() != current
            && entry.file_type().is_ok_and(|t| t.is_file())
        {
            let _ = std::fs::remove_file(entry.path());
        }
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
