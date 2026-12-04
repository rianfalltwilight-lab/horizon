//! The pack's server in the instance's Multiplayer list (`serverList`), as the updater writes
//! it: a new `servers.dat` holding only it, or (`mergePreferred`) the player's list with it moved
//! or added to the top and every other entry left byte for byte.

fn string(s: &str) -> Vec<u8> {
    let raw = s.as_bytes();
    let mut out = (raw.len() as u16).to_be_bytes().to_vec();
    out.extend_from_slice(raw);
    out
}

fn named(kind: u8, name: &str) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend(string(name));
    out
}

/// One server entry's compound body: name, ip, accept textures, end.
fn entry(name: &str, ip: &str) -> Vec<u8> {
    let mut out = named(8, "name");
    out.extend(string(name));
    out.extend(named(8, "ip"));
    out.extend(string(ip));
    out.extend(named(1, "acceptTextures"));
    out.extend([1, 0]);
    out
}

/// A `servers.dat` holding only `name` at `ip`.
pub fn fresh(name: &str, ip: &str) -> Vec<u8> {
    let mut out = named(10, "");
    out.extend(named(9, "servers"));
    out.push(10);
    out.extend(1i32.to_be_bytes());
    out.extend(entry(name, ip));
    out.push(0);
    out
}

/// A reader over uncompressed NBT that only measures: where each tag's payload ends.
struct Walk<'a>(&'a [u8]);

impl Walk<'_> {
    fn take(&self, pos: usize, count: usize) -> Result<usize, String> {
        pos.checked_add(count)
            .filter(|&end| end <= self.0.len())
            .ok_or_else(|| "servers.dat is cut short".to_owned())
    }

    fn i32_at(&self, pos: usize) -> Result<i32, String> {
        self.take(pos, 4)?;
        Ok(i32::from_be_bytes(
            self.0[pos..pos + 4].try_into().expect("4 bytes"),
        ))
    }

    /// The end of the string at `pos`.
    fn string(&self, pos: usize) -> Result<usize, String> {
        let end = self.take(pos, 2)?;
        let len = u16::from_be_bytes([self.0[pos], self.0[pos + 1]]) as usize;
        self.take(end, len)
    }

    fn payload(&self, kind: u8, pos: usize, depth: u32) -> Result<usize, String> {
        if depth > 64 {
            return Err("NBT nesting too deep".into());
        }
        Ok(match kind {
            1 => self.take(pos, 1)?,
            2 => self.take(pos, 2)?,
            3 | 5 => self.take(pos, 4)?,
            4 | 6 => self.take(pos, 8)?,
            8 => self.string(pos)?,
            7 | 11 | 12 => {
                let count = self.i32_at(pos)?;
                let width = match kind {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let count = usize::try_from(count).map_err(|_| "negative array".to_owned())?;
                self.take(pos + 4, count * width)?
            }
            9 => {
                self.take(pos, 5)?;
                let child = self.0[pos];
                let count = self.i32_at(pos + 1)?;
                if count < 0 || (count > 0 && child == 0) {
                    return Err("invalid NBT list".into());
                }
                let mut at = pos + 5;
                for _ in 0..count {
                    at = self.payload(child, at, depth + 1)?;
                }
                at
            }
            10 => {
                let mut at = pos;
                loop {
                    self.take(at, 1)?;
                    let child = self.0[at];
                    at += 1;
                    if child == 0 {
                        return Ok(at);
                    }
                    at = self.payload(child, self.string(at)?, depth + 1)?;
                }
            }
            _ => return Err("unknown NBT tag".into()),
        })
    }

    /// The tags of the compound whose body starts at `pos`: kind, name, payload start and end.
    fn tags(&self, mut pos: usize) -> Result<Vec<(u8, String, usize, usize)>, String> {
        let mut out = Vec::new();
        loop {
            self.take(pos, 1)?;
            let kind = self.0[pos];
            if kind == 0 {
                return Ok(out);
            }
            let body = self.string(pos + 1)?;
            let name = String::from_utf8_lossy(&self.0[pos + 3..body]).into_owned();
            let end = self.payload(kind, body, 0)?;
            out.push((kind, name, body, end));
            pos = end;
        }
    }
}

/// `data` (the player's `servers.dat`, if any) with `name` at `ip` first: moved there when the
/// list holds that address already, else added. Errs on a file it can't read safely (it is
/// then left as it is).
pub fn merge_preferred(data: Option<&[u8]>, name: &str, ip: &str) -> Result<Vec<u8>, String> {
    let Some(raw) = data else {
        return Ok(fresh(name, ip));
    };
    if raw.starts_with(&[0x1f, 0x8b]) {
        return Err("compressed servers.dat".into());
    }
    let walk = Walk(raw);
    if raw.first() != Some(&10) {
        return Err("servers.dat is not an NBT compound".into());
    }
    let root_start = walk.string(1)?;
    if walk.payload(10, root_start, 0)? != raw.len() {
        return Err("trailing data in servers.dat".into());
    }
    let tags = walk.tags(root_start)?;
    let lists: Vec<_> = tags
        .iter()
        .filter(|(kind, key, _, _)| key == "servers" && *kind == 9)
        .collect();
    let new_entry = entry(name, ip);
    let result = match lists.as_slice() {
        [] => {
            if tags.iter().any(|(_, key, _, _)| key == "servers") {
                return Err("invalid servers tag".into());
            }
            let mut out = raw[..raw.len() - 1].to_vec();
            out.extend(named(9, "servers"));
            out.push(10);
            out.extend(1i32.to_be_bytes());
            out.extend(&new_entry);
            out.push(0);
            out
        }
        [(_, _, body, end)] => {
            let (body, end) = (*body, *end);
            let subtype = raw[body];
            let count = walk.i32_at(body + 1)?;
            if subtype != 10 && !(count == 0 && subtype == 0) {
                return Err("the servers list must hold compounds".into());
            }
            let mut pos = body + 5;
            let mut entries: Vec<&[u8]> = Vec::new();
            let mut preferred = None;
            for i in 0..count as usize {
                let finish = walk.payload(10, pos, 0)?;
                for (kind, key, value, _) in walk.tags(pos)? {
                    if kind == 8 && key == "ip" && preferred.is_none() {
                        let address = String::from_utf8_lossy(&raw[value + 2..walk.string(value)?]);
                        if address.trim().to_lowercase() == ip.trim().to_lowercase() {
                            preferred = Some(i);
                        }
                    }
                }
                entries.push(&raw[pos..finish]);
                pos = finish;
            }
            match preferred {
                None => entries.insert(0, &new_entry),
                Some(i) => {
                    let e = entries.remove(i);
                    entries.insert(0, e);
                }
            }
            let mut out = raw[..body].to_vec();
            out.push(10);
            out.extend((entries.len() as i32).to_be_bytes());
            for e in entries {
                out.extend_from_slice(e);
            }
            out.extend_from_slice(&raw[end..]);
            out
        }
        _ => return Err("two servers lists".into()),
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_packs_server_goes_first_and_the_players_stay() {
        let one = fresh("Mine", "mine.example:25565");
        // Add the pack's: it leads, the player's follows unchanged.
        let two = merge_preferred(Some(&one), "复活", "play.example").unwrap();
        let mine_entry = entry("Mine", "mine.example:25565");
        let pack_entry = entry("复活", "play.example");
        let mut want = named(10, "");
        want.extend(named(9, "servers"));
        want.push(10);
        want.extend(2i32.to_be_bytes());
        want.extend(&pack_entry);
        want.extend(&mine_entry);
        want.push(0);
        assert_eq!(two, want);
        // Already there (any case): nothing changes.
        assert_eq!(
            merge_preferred(Some(&two), "x", "PLAY.example").unwrap(),
            two
        );
        // An unreadable file is refused, not rewritten.
        assert!(merge_preferred(Some(b"\x1f\x8bjunk"), "x", "y").is_err());
        assert!(merge_preferred(Some(&one[..one.len() - 2]), "x", "y").is_err());
    }
}
