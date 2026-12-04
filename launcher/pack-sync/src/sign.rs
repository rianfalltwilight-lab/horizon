//! Signed manifests. The pack's publisher signs `server-manifest.json` with Ed25519 and puts the
//! signatures beside it, at `signatures/<SHA-256 of the manifest's bytes>.sig` ([`sig_url`]):
//!
//! ```json
//! {"format": 1, "signatures": [{"key": "<public key>", "sig": "<signature>"}]}
//! ```
//!
//! Keys and signatures are base64url without padding; what is signed is [`DOMAIN`] followed by the
//! manifest's exact bytes. Named by the manifest's hash, a signature is written before the manifest
//! it signs and never changes: a player (or a CDN's cache) never sees a manifest with another
//! release's signature. More than one signature lets the admins change keys: a release signed
//! with the old key and the new one teaches the new one to every instance that trusts the old.
//!
//! An instance trusts the keys in [`KEYS`]: the ones a `rekindle://` link carried when it was
//! added, else the first that signed a manifest it fetched. From then on a manifest none of them
//! signed is refused. A pack that signs nothing still works, unsigned.
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use std::path::Path;

/// The trusted keys, in the instance: a JSON list.
pub const KEYS: &str = ".rekindle-pack-keys.json";
/// Put before the manifest's bytes, so a signature over a manifest is good for nothing else.
pub const DOMAIN: &[u8] = b"rekindle-pack-manifest-v1\n";
/// The address of the signatures of `manifest` (its bytes), fetched from `manifest_url`:
/// `signatures/<SHA-256>.sig` in the manifest's folder.
pub fn sig_url(manifest_url: &str, manifest: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let path = manifest_url
        .split_once(['?', '#'])
        .map_or(manifest_url, |(path, _)| path);
    let folder = path.rsplit_once('/').map_or(path, |(folder, _)| folder);
    let hash = crate::fetch::hex(&Sha256::digest(manifest));
    format!("{folder}/signatures/{hash}.sig")
}

/// A key as the launcher keeps it: base64url of its 32 bytes, padding and `+/` spellings
/// accepted. None when it is not one.
pub fn normalize_key(key: &str) -> Option<String> {
    let text = key
        .trim()
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_");
    let bytes = URL_SAFE_NO_PAD.decode(text.as_bytes()).ok()?;
    (bytes.len() == 32).then(|| URL_SAFE_NO_PAD.encode(bytes))
}

/// A key's short name, for the player: its first eight characters.
pub fn fingerprint(key: &str) -> String {
    key.chars().take(8).collect()
}

/// The keys whose signatures in `sig_file` are good for `manifest`, in the file's order.
pub fn signers(manifest: &[u8], sig_file: &[u8]) -> Vec<String> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(sig_file) else {
        return Vec::new();
    };
    let mut message = DOMAIN.to_vec();
    message.extend_from_slice(manifest);
    let mut out = Vec::new();
    for s in v["signatures"].as_array().into_iter().flatten() {
        let (Some(key), Some(sig)) = (s["key"].as_str(), s["sig"].as_str()) else {
            continue;
        };
        let Some(key) = normalize_key(key) else {
            continue;
        };
        let Ok(sig) = URL_SAFE_NO_PAD.decode(sig.trim().trim_end_matches('=')) else {
            continue;
        };
        let Ok(raw) = URL_SAFE_NO_PAD.decode(&key) else {
            continue;
        };
        let public = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, raw);
        if public.verify(&message, &sig).is_ok() && !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

/// The keys the instance at `root` trusts.
pub fn trusted(root: &Path) -> Vec<String> {
    std::fs::read(root.join(KEYS))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
        .iter()
        .filter_map(|k| normalize_key(k))
        .collect()
}

/// Adds `keys` to the ones the instance at `root` trusts.
pub fn trust(root: &Path, keys: &[String]) -> std::io::Result<()> {
    let mut all = trusted(root);
    let before = all.len();
    for key in keys.iter().filter_map(|k| normalize_key(k)) {
        if !all.contains(&key) {
            all.push(key);
        }
    }
    if all.len() == before && root.join(KEYS).is_file() {
        return Ok(());
    }
    let temp = root.join(format!("{KEYS}.tmp"));
    std::fs::write(&temp, serde_json::to_vec_pretty(&all)?)?;
    std::fs::rename(temp, root.join(KEYS))
}

/// How a fetched manifest stands against the keys an instance trusts.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Signed by a trusted key; every key that signed it (old and new, when changing keys).
    Trusted(Vec<String>),
    /// Signed, and the instance trusts no key yet: the keys to trust from now on.
    New(Vec<String>),
    /// Signed by none, and the instance trusts no key: works, unsigned.
    Unsigned,
    /// The instance trusts keys and none signed it.
    Refused,
}

pub fn judge(trusted: &[String], signers: Vec<String>) -> Verdict {
    if trusted.is_empty() {
        if signers.is_empty() {
            Verdict::Unsigned
        } else {
            Verdict::New(signers)
        }
    } else if signers.iter().any(|k| trusted.contains(k)) {
        Verdict::Trusted(signers)
    } else {
        Verdict::Refused
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn pair(seed: u8) -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
    }

    fn sig_file(manifest: &[u8], pairs: &[&Ed25519KeyPair]) -> Vec<u8> {
        let mut message = DOMAIN.to_vec();
        message.extend_from_slice(manifest);
        let signatures: Vec<serde_json::Value> = pairs
            .iter()
            .map(|p| {
                serde_json::json!({
                    "key": URL_SAFE_NO_PAD.encode(p.public_key().as_ref()),
                    "sig": URL_SAFE_NO_PAD.encode(p.sign(&message).as_ref()),
                })
            })
            .collect();
        serde_json::to_vec(&serde_json::json!({"format": 1, "signatures": signatures})).unwrap()
    }

    fn key(p: &Ed25519KeyPair) -> String {
        URL_SAFE_NO_PAD.encode(p.public_key().as_ref())
    }

    /// RFC 8032 §7.1, test 1: the publisher's signatures are plain Ed25519.
    #[test]
    fn a_signature_is_plain_ed25519() {
        let hex = |s: &str| -> Vec<u8> {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        };
        let public = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let sig = hex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        );
        let ring_key = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public);
        assert!(ring_key.verify(b"", &sig).is_ok());
    }

    #[test]
    fn only_a_good_signature_of_these_bytes_counts() {
        let (a, b) = (pair(1), pair(2));
        let manifest = br#"{"format":2,"files":[]}"#;
        let both = sig_file(manifest, &[&a, &b]);
        assert_eq!(signers(manifest, &both), [key(&a), key(&b)]);
        // A changed manifest, or the bare manifest signed without the domain, counts for nothing.
        assert!(signers(br#"{"format":2,"files":[1]}"#, &both).is_empty());
        let bare = serde_json::json!({"signatures": [{
            "key": key(&a),
            "sig": URL_SAFE_NO_PAD.encode(a.sign(manifest).as_ref()),
        }]});
        assert!(signers(manifest, &serde_json::to_vec(&bare).unwrap()).is_empty());
        assert!(signers(manifest, b"not json").is_empty());
    }

    #[test]
    fn trust_is_first_use_and_follows_a_key_change() {
        let (old, new, stranger) = (key(&pair(1)), key(&pair(2)), key(&pair(3)));
        assert_eq!(judge(&[], vec![]), Verdict::Unsigned);
        assert_eq!(
            judge(&[], vec![old.clone()]),
            Verdict::New(vec![old.clone()])
        );
        let known = vec![old.clone()];
        assert_eq!(judge(&known, vec![]), Verdict::Refused, "signature removed");
        assert_eq!(judge(&known, vec![stranger]), Verdict::Refused);
        assert_eq!(
            judge(&known, vec![old.clone(), new.clone()]),
            Verdict::Trusted(vec![old.clone(), new.clone()])
        );

        let dir = tempfile::tempdir().unwrap();
        trust(dir.path(), std::slice::from_ref(&old)).unwrap();
        trust(dir.path(), &[old.clone(), new.clone()]).unwrap();
        assert_eq!(trusted(dir.path()), [old, new]);
    }

    #[test]
    fn keys_and_addresses_take_any_spelling() {
        let k = key(&pair(7));
        let standard =
            base64::engine::general_purpose::STANDARD.encode(URL_SAFE_NO_PAD.decode(&k).unwrap());
        assert_eq!(normalize_key(&standard).as_deref(), Some(k.as_str()));
        assert_eq!(normalize_key("short"), None);
        // SHA-256 of "abc" (FIPS 180-2).
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(
            sig_url("https://a.example/t/server-manifest.json?x=1", b"abc"),
            format!("https://a.example/t/signatures/{abc}.sig")
        );
    }
}
