//! The manifest's relative paths, kept inside the instance: no `..`, no absolute or drive paths,
//! and no link on the way below the instance folder. The instance folder itself is taken as the
//! system resolves it, so a link above it (macOS's `/var`, a `/home` that points elsewhere) is
//! not the pack's business.
use std::path::{Path, PathBuf};

/// `rel` with `\` as `/`, refused when it could leave the folder it is joined to.
pub fn safe_rel(rel: &str) -> Result<String, String> {
    let rel = rel.replace('\\', "/");
    let rel = rel.trim();
    let bad = rel.is_empty()
        || rel.starts_with('/')
        || rel
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == ".." || part.contains(':'));
    if bad {
        return Err(rel.to_owned());
    }
    Ok(rel.to_owned())
}

/// The key a path is compared by: lower case, as the updater compares them.
pub fn rel_key(rel: &str) -> Result<String, String> {
    Ok(safe_rel(rel)?.to_lowercase())
}

/// `root` joined with `rel`, refused when a folder or file on the way below `root` is a link
/// (a symlink, or on Windows a junction). `root` is the instance folder as
/// [`std::fs::canonicalize`] gave it.
pub fn join_safe(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = safe_rel(rel)?;
    let mut path = root.to_path_buf();
    for part in rel.split('/') {
        path.push(part);
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(rel);
        }
    }
    Ok(path)
}

/// Whether `rel` matches one of `globs` as Python's `fnmatch` would, case ignored: `*` any run
/// of characters (`/` too), `?` one character, `[…]` one of a set (`[!…]` none of it).
pub fn glob_match<S: AsRef<str>>(rel: &str, globs: &[S]) -> bool {
    let rel: Vec<char> = rel.replace('\\', "/").to_lowercase().chars().collect();
    globs.iter().any(|g| {
        let pattern = g.as_ref().replace('\\', "/");
        let pattern: Vec<char> = pattern
            .trim_start_matches('/')
            .to_lowercase()
            .chars()
            .collect();
        matches(&pattern, &rel)
    })
}

fn matches(p: &[char], s: &[char]) -> bool {
    // Backtracking over the last `*`, as fnmatch's translated regex would match.
    let (mut pi, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star = Some((pi, si));
                    pi += 1;
                    continue;
                }
                '?' => {
                    pi += 1;
                    si += 1;
                    continue;
                }
                '[' => {
                    if let Some((hit, next)) = class(p, pi, s[si]) {
                        if hit {
                            pi = next;
                            si += 1;
                            continue;
                        }
                    } else if s[si] == '[' {
                        pi += 1;
                        si += 1;
                        continue;
                    }
                }
                c if c == s[si] => {
                    pi += 1;
                    si += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((sp, ss)) => {
                pi = sp + 1;
                si = ss + 1;
                star = Some((sp, ss + 1));
            }
            None => return false,
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// The set at `p[at]` (a `[`): whether `c` is in it and where the pattern goes on; None when
/// the `[` has no closing `]` (then it is a plain `[`).
fn class(p: &[char], at: usize, c: char) -> Option<(bool, usize)> {
    let mut i = at + 1;
    let negate = matches!(p.get(i), Some('!'));
    if negate {
        i += 1;
    }
    let start = i;
    let mut hit = false;
    while i < p.len() && (p[i] != ']' || i == start) {
        if i + 2 < p.len() && p[i + 1] == '-' && p[i + 2] != ']' {
            hit |= (p[i]..=p[i + 2]).contains(&c);
            i += 3;
        } else {
            hit |= p[i] == c;
            i += 1;
        }
    }
    (i < p.len()).then_some((hit != negate, i + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_could_leave_the_instance_are_refused() {
        for bad in [
            "",
            "/etc/x",
            "../x",
            "mods/../../x",
            "a//b",
            "./a",
            "C:/x",
            "mods/a:b",
        ] {
            assert!(safe_rel(bad).is_err(), "{bad:?}");
        }
        assert_eq!(safe_rel("mods\\a.jar").unwrap(), "mods/a.jar");
    }

    #[test]
    fn globs_match_as_fnmatch_does() {
        assert!(glob_match("config/a/b.toml", &["config/**"]));
        assert!(glob_match("Config/A.toml", &["config/*"]));
        assert!(glob_match("options.txt", &["options.txt"]));
        assert!(glob_match("mods/x1.jar", &["mods/x?.jar"]));
        assert!(glob_match("mods/xa.jar", &["mods/x[a-c].jar"]));
        assert!(!glob_match("mods/xd.jar", &["mods/x[a-c].jar"]));
        assert!(glob_match("mods/xd.jar", &["mods/x[!a-c].jar"]));
        assert!(!glob_match("config.toml", &["config/*"]));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_below_the_instance_is_refused_but_one_above_it_is_not() {
        let dir = tempfile::tempdir().unwrap();
        // The temporary folder may itself sit under a link (macOS's /var): canonical, it's fine.
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("real")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("mods")).unwrap();
        assert!(join_safe(&root, "config/a.toml").is_ok());
        assert!(join_safe(&root, "mods/a.jar").is_err());
    }
}
