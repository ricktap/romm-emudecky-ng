//! What an archive is (by its first bytes, never its file name) and which members may be written (ADR-0024).
//!
//! RomM's PC archives often come without an extension or with the wrong one (`Queen_Trainer_1.05-linux` is a
//! `.tar.bz2`), so the format is sniffed. Member paths from an archive are untrusted: this is the one place that decides
//! whether a member name or a link target stays inside the folder being extracted into.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    SevenZip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
}

/// Bytes needed by [`sniff`]: the tar magic sits at offset 257.
pub const SNIFF_LEN: usize = 265;

pub fn sniff(head: &[u8]) -> Option<ArchiveFormat> {
    let starts = |magic: &[u8]| head.starts_with(magic);
    if starts(b"PK\x03\x04") || starts(b"PK\x05\x06") {
        Some(ArchiveFormat::Zip)
    } else if starts(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        Some(ArchiveFormat::SevenZip)
    } else if starts(b"BZh") {
        Some(ArchiveFormat::TarBz2)
    } else if starts(&[0x28, 0xB5, 0x2F, 0xFD]) {
        Some(ArchiveFormat::TarZst)
    } else if starts(&[0x1F, 0x8B]) {
        Some(ArchiveFormat::TarGz)
    } else if starts(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]) {
        Some(ArchiveFormat::TarXz)
    } else if head.len() >= 262 && &head[257..262] == b"ustar" {
        Some(ArchiveFormat::Tar)
    } else {
        None
    }
}

/// The clean components of a member name, or `None` when it is absolute, climbs out (`..`), has a drive prefix or an
/// empty name. Leading `./` and doubled slashes are dropped; backslashes count as separators (Windows archivers).
pub fn safe_components(name: &str) -> Option<Vec<String>> {
    let name = name.replace('\\', "/");
    if name.starts_with('/') || name.contains('\0') {
        return None;
    }
    let mut out = Vec::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            p if p.len() >= 2 && p.as_bytes()[1] == b':' && p.as_bytes()[0].is_ascii_alphabetic() && out.is_empty() => {
                return None;
            }
            p => out.push(p.to_string()),
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Whether a symlink/hardlink stored at `dir` (the member's parent components) pointing at `target` stays inside the
/// extraction root. Lexical: the target is resolved against `dir` without touching the disk.
pub fn link_stays_inside(dir: &[String], target: &str) -> bool {
    if target.starts_with('/') || target.contains('\0') {
        return false;
    }
    let mut depth = dir.len() as i64;
    for part in target.replace('\\', "/").split('/') {
        match part {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => depth += 1,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_head() -> Vec<u8> {
        let mut h = vec![0u8; SNIFF_LEN];
        h[257..262].copy_from_slice(b"ustar");
        h
    }

    #[test]
    fn sniffs_every_supported_format_by_magic() {
        assert_eq!(sniff(b"PK\x03\x04rest"), Some(ArchiveFormat::Zip));
        assert_eq!(sniff(b"PK\x05\x06"), Some(ArchiveFormat::Zip));
        assert_eq!(sniff(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0]), Some(ArchiveFormat::SevenZip));
        assert_eq!(sniff(b"BZh91AY"), Some(ArchiveFormat::TarBz2));
        assert_eq!(sniff(&[0x28, 0xB5, 0x2F, 0xFD, 0]), Some(ArchiveFormat::TarZst));
        assert_eq!(sniff(&[0x1F, 0x8B, 8]), Some(ArchiveFormat::TarGz));
        assert_eq!(sniff(&[0xFD, b'7', b'z', b'X', b'Z', 0]), Some(ArchiveFormat::TarXz));
        assert_eq!(sniff(&tar_head()), Some(ArchiveFormat::Tar));
    }

    #[test]
    fn anything_else_is_not_an_archive() {
        assert_eq!(sniff(b""), None);
        assert_eq!(sniff(b"<html>404</html>"), None);
        assert_eq!(sniff(&vec![0u8; SNIFF_LEN]), None);
    }

    #[test]
    fn member_names() {
        assert_eq!(safe_components("a/b.txt"), Some(vec!["a".into(), "b.txt".into()]));
        assert_eq!(safe_components("./a//b/"), Some(vec!["a".into(), "b".into()]));
        assert_eq!(safe_components("a\\b"), Some(vec!["a".into(), "b".into()]));
        for bad in ["/etc/passwd", "../x", "a/../../x", "a/..", "", ".", "C:/x", "a\0b"] {
            assert_eq!(safe_components(bad), None, "{bad:?}");
        }
        assert!(safe_components("dir:name/x").is_some());
    }

    #[test]
    fn link_targets() {
        let dir = vec!["game".to_string(), "lib".to_string()];
        assert!(link_stays_inside(&dir, "libpython.so"));
        assert!(link_stays_inside(&dir, "../data/x"));
        assert!(link_stays_inside(&dir, "../../top"));
        assert!(!link_stays_inside(&dir, "../../../out"));
        assert!(!link_stays_inside(&dir, "/etc/passwd"));
        assert!(!link_stays_inside(&[], ".."));
        assert!(link_stays_inside(&[], "a/../b"));
    }
}
