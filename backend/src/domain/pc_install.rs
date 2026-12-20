//! Where PC games (ADR-0024) may be installed: which mounted drives qualify and how a chosen drive becomes an
//! install root. Pure: the caller reads `/proc/mounts` and reports free space.

/// The system name `platform_map` gives RomM's Windows / Linux / PC platforms. Games of this system are installed as
/// folders the game launches from itself, not as ROMs for an emulator.
pub const PC_NATIVE: &str = "pc-native";

/// Folder inside the chosen drive that holds the games (`<drive>/Games/<GameDir>`).
pub const GAMES_DIR: &str = "Games";

/// Hidden folders inside `<drive>/Games`: archives and extraction in progress, and the Proton prefixes.
pub const TMP_DIR: &str = ".romm-tmp";
pub const PREFIX_DIR: &str = ".prefixes";
/// Written into a game folder so a retry of the same install may replace it, and nothing else may.
pub const MARKER_FILE: &str = ".emudecky-rom-id";

/// Whether `dir` is a game folder this plugin may delete: a direct, non-hidden child of a `Games` folder.
pub fn is_game_dir(dir: &str) -> bool {
    let path = std::path::Path::new(dir);
    let (Some(name), Some(parent)) = (path.file_name().and_then(|n| n.to_str()), path.parent()) else {
        return false;
    };
    path.is_absolute()
        && !dir.split('/').any(|c| c == "..")
        && !name.starts_with('.')
        && parent.file_name().and_then(|n| n.to_str()) == Some(GAMES_DIR)
}

/// The Proton prefix of the game in `game_dir`: next to it, so it survives recreating the Steam tile.
pub fn prefix_dir(game_dir: &str) -> Option<String> {
    let path = std::path::Path::new(game_dir);
    let (name, parent) = (path.file_name()?.to_str()?, path.parent()?.to_str()?);
    Some(format!("{parent}/{PREFIX_DIR}/{name}"))
}

pub fn is_pc_native(system: &str) -> bool {
    system == PC_NATIVE
}

/// One mounted filesystem from `/proc/mounts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub mount_point: String,
    pub fs_type: String,
}

/// What kind of storage a candidate is, for the picker's label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveKind {
    /// The user's home directory (the internal drive).
    Internal,
    /// Removable or extra storage mounted under `/run/media`, `/media`, `/mnt` or `/var/mnt`.
    External,
}

/// A place a game folder may go: `mount_point` is the drive, [`Drive::install_root`] the `Games` folder on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    pub mount_point: String,
    pub label: String,
    pub kind: DriveKind,
}

impl Drive {
    pub fn install_root(&self) -> String {
        join_games(&self.mount_point)
    }
}

pub fn join_games(mount_point: &str) -> String {
    format!("{}/{GAMES_DIR}", mount_point.trim_end_matches('/'))
}

/// Mount roots under which extra drives show up (SteamOS: `/run/media`; Bazzite and others: `/var/mnt`, `/mnt`).
pub const EXTERNAL_ROOTS: [&str; 4] = ["/run/media/", "/media/", "/mnt/", "/var/mnt/"];

/// Filesystems that can hold a game folder (case-sensitive names, exec bits, long paths).
const GAME_FILESYSTEMS: [&str; 6] = ["ext4", "ext3", "btrfs", "xfs", "f2fs", "bcachefs"];

/// `/proc/mounts` escapes space, tab, newline and backslash as `\040`, `\011`, `\012`, `\134`.
fn unescape_mount_field(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(|b| (b'0'..=b'7').contains(b))
        {
            let value = (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            out.push(value);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_mounts(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _device = fields.next()?;
            let mount_point = unescape_mount_field(fields.next()?);
            let fs_type = fields.next()?.to_string();
            Some(Mount { mount_point, fs_type })
        })
        .collect()
}

/// The drives a user may pick: their home (internal) and every real, game-capable filesystem mounted under an
/// external root. Read-only mounts and pseudo filesystems are left out by the filesystem allow-list; the caller drops
/// drives it cannot write to.
pub fn candidate_drives(mounts: &[Mount], home: &str, external_roots: &[&str]) -> Vec<Drive> {
    let home = home.trim_end_matches('/');
    let mut drives = vec![Drive {
        mount_point: home.to_string(),
        label: "Internal storage".to_string(),
        kind: DriveKind::Internal,
    }];
    for mount in mounts {
        let point = mount.mount_point.trim_end_matches('/');
        let external = external_roots.iter().any(|root| mount.mount_point.starts_with(root));
        if !external || point.contains("..") || !GAME_FILESYSTEMS.contains(&mount.fs_type.as_str()) {
            continue;
        }
        if drives.iter().any(|d| d.mount_point == point) {
            continue;
        }
        let name = point.rsplit('/').next().unwrap_or(point);
        drives.push(Drive {
            mount_point: point.to_string(),
            label: format!("SD card / drive: {name}"),
            kind: DriveKind::External,
        });
    }
    drives
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTS: &str = "\
/dev/nvme0n1p8 /home ext4 rw,relatime 0 0
tmpfs /run/user/1000 tmpfs rw 0 0
/dev/mmcblk0p1 /run/media/deck/85b1ff4d-4ebe-4574-949a-304d77a5a903 ext4 rw 0 0
/dev/sda1 /var/mnt/Big\\040Games btrfs rw 0 0
/dev/sdb1 /run/media/deck/USB vfat rw 0 0
/dev/sdc1 /mnt/../etc ext4 rw 0 0
/dev/sdd1 /opt/other ext4 rw 0 0
";

    #[test]
    fn parses_and_unescapes() {
        let mounts = parse_mounts(MOUNTS);
        assert_eq!(mounts.len(), 7);
        assert_eq!(mounts[3].mount_point, "/var/mnt/Big Games");
        assert_eq!(mounts[3].fs_type, "btrfs");
    }

    #[test]
    fn parse_skips_short_lines_and_keeps_plain_backslash() {
        let mounts = parse_mounts("garbage\n\n/dev/x /mnt/a\\ ext4 rw 0 0\n/dev/y /mnt/b\\04 ext4 rw 0 0\n");
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].mount_point, "/mnt/a\\");
        assert_eq!(mounts[1].mount_point, "/mnt/b\\04");
    }

    #[test]
    fn candidates_are_home_plus_game_capable_external() {
        let drives = candidate_drives(&parse_mounts(MOUNTS), "/home/deck/", &EXTERNAL_ROOTS);
        let points: Vec<_> = drives.iter().map(|d| d.mount_point.as_str()).collect();
        assert_eq!(
            points,
            [
                "/home/deck",
                "/run/media/deck/85b1ff4d-4ebe-4574-949a-304d77a5a903",
                "/var/mnt/Big Games"
            ]
        );
        assert_eq!(drives[0].kind, DriveKind::Internal);
        assert_eq!(drives[2].label, "SD card / drive: Big Games");
        assert_eq!(drives[2].install_root(), "/var/mnt/Big Games/Games");
    }

    #[test]
    fn duplicate_mounts_listed_once() {
        let text = "/dev/a /mnt/x ext4 rw 0 0\n/dev/a /mnt/x/ ext4 rw 0 0\n";
        assert_eq!(candidate_drives(&parse_mounts(text), "/home/u", &EXTERNAL_ROOTS).len(), 2);
    }

    #[test]
    fn pc_native_name() {
        assert!(is_pc_native("pc-native"));
        assert!(!is_pc_native("dos"));
        assert_eq!(join_games("/mnt/x/"), "/mnt/x/Games");
    }

    #[test]
    fn game_dirs_and_prefixes() {
        assert!(is_game_dir("/run/media/deck/SD/Games/ProjectPossible"));
        for bad in ["/run/media/deck/SD/Games", "/run/media/deck/SD/Games/.prefixes", "/home/deck/Games/../x/Games", "Games/x", "/a/Other/x", "/", ""] {
            assert!(!is_game_dir(bad), "{bad}");
        }
        assert_eq!(prefix_dir("/mnt/d/Games/Foo").as_deref(), Some("/mnt/d/Games/.prefixes/Foo"));
        assert_eq!(prefix_dir("/"), None);
    }
}
