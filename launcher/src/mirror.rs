//! Where a file Mojang or a mod loader serves can also be found when its own host fails: the
//! BMCLAPI mirror ([`horizon_addresses::MINECRAFT_MIRROR`]), which many players in China reach
//! better than Mojang's hosts. Only files with a listed SHA-1 are asked of it, and the copy it
//! sends is kept only if it matches, so the mirror can make a download work but never change it.

use horizon_addresses::MINECRAFT_MIRROR;

/// Hosts the mirror serves under the same path.
const SAME_PATH: &[&str] = &[
    "piston-data.mojang.com",
    "piston-meta.mojang.com",
    "launchermeta.mojang.com",
    "launcher.mojang.com",
];

/// Hosts the mirror serves under a folder of its own.
const UNDER: &[(&str, &str)] = &[
    ("resources.download.minecraft.net", "/assets"),
    ("libraries.minecraft.net", "/maven"),
    ("maven.minecraftforge.net", "/maven"),
    ("maven.fabricmc.net", "/maven"),
];

/// The mirror's address for `url`, when it carries that file; none for other hosts, or when
/// `HORIZON_LAUNCHER_NO_MIRROR` is set.
pub fn of(url: &str) -> Option<String> {
    if std::env::var_os("HORIZON_LAUNCHER_NO_MIRROR").is_some() {
        return None;
    }
    mapped(url, MINECRAFT_MIRROR)
}

fn mapped(url: &str, mirror: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_at(rest.find('/')?);
    let host = host.to_ascii_lowercase();
    if SAME_PATH.contains(&host.as_str()) {
        return Some(format!("{mirror}{path}"));
    }
    UNDER
        .iter()
        .find(|(h, _)| *h == host)
        .map(|(_, folder)| format!("{mirror}{folder}{path}"))
}

#[cfg(test)]
mod tests {
    use super::mapped;

    const M: &str = "https://mirror.example";

    #[test]
    fn official_files_map_to_the_mirror_and_others_do_not() {
        assert_eq!(
            mapped(
                "https://piston-data.mojang.com/v1/objects/abc/client.jar",
                M
            )
            .as_deref(),
            Some("https://mirror.example/v1/objects/abc/client.jar")
        );
        assert_eq!(
            mapped("https://resources.download.minecraft.net/ab/abcdef", M).as_deref(),
            Some("https://mirror.example/assets/ab/abcdef")
        );
        assert_eq!(
            mapped(
                "https://libraries.minecraft.net/com/mojang/brigadier/1.0/b.jar",
                M
            )
            .as_deref(),
            Some("https://mirror.example/maven/com/mojang/brigadier/1.0/b.jar")
        );
        assert_eq!(mapped("https://cdn.modrinth.com/data/x.jar", M), None);
        assert_eq!(
            mapped("https://piston-data.mojang.com.evil.example/x", M),
            None
        );
    }
}
