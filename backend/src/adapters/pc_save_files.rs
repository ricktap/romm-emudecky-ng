//! The disk side of PC game save sync (ADR-0024): reading and replacing a save folder, finding a Ren'Py game's
//! `save_directory`, and listing the folders a play session may have written.
//!
//! Replacing a save never deletes the old one: it is renamed to `<folder>.romm-backup[-n]` first, and a failed swap
//! puts it back. Symbolic links inside a save are never followed or created.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::domain::pc_install::prefix_dir;
use crate::domain::pc_save::{
    find_save_directory, is_options_script, is_safe_folder, is_throwaway, rpa_index, script_text,
};
use crate::domain::save_archive::{ArchiveEntry, MAX_ENTRIES, MAX_TOTAL_BYTES};
use crate::domain::switch_save::FolderStamp;

/// Compiled scripts and sources looked at when a game has no `options` file we can read.
const MAX_SCRIPTS: usize = 400;
const MAX_SCRIPT_FILE: u64 = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct PcSaveFiles {
    home: PathBuf,
}

fn mtime(meta: &fs::Metadata) -> f64 {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64())
}

fn stamp_of(dir: &Path) -> FolderStamp {
    let mut stamp = FolderStamp { files: 0, bytes: 0, newest: 0 };
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(read) = fs::read_dir(&d) else { continue };
        for entry in read.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() && !is_throwaway(&entry.file_name().to_string_lossy()) {
                if let Ok(meta) = entry.metadata() {
                    stamp.files += 1;
                    stamp.bytes += meta.len();
                    stamp.newest = stamp.newest.max(mtime(&meta) as i64);
                }
            }
        }
    }
    stamp
}

fn backup_name(dir: &Path) -> PathBuf {
    let base = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let first = dir.with_file_name(format!("{base}.romm-backup"));
    if !first.exists() {
        return first;
    }
    (1u32..).map(|n| dir.with_file_name(format!("{base}.romm-backup-{n}"))).find(|p| !p.exists()).unwrap_or(first)
}

impl PcSaveFiles {
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }

    pub fn renpy_dir(&self, folder: &str) -> Option<PathBuf> {
        is_safe_folder(folder).then(|| self.home.join(".renpy").join(folder))
    }

    /// `<prefix>/pfx/drive_c/users/steamuser`, where Proton keeps a game's user data.
    fn steamuser(&self, game_dir: &str) -> Option<PathBuf> {
        Some(PathBuf::from(prefix_dir(game_dir)?).join("pfx/drive_c/users/steamuser"))
    }

    pub fn proton_dir(&self, game_dir: &str, rel: &str) -> Option<PathBuf> {
        crate::domain::pc_save::is_safe_rel(rel).then(|| self.steamuser(game_dir).map(|s| s.join(rel)))?
    }

    pub fn prefix_ready(&self, game_dir: &str) -> bool {
        self.steamuser(game_dir).is_some_and(|p| p.is_dir())
    }

    /// Every file of the save under `dir`, named `prefix + path relative to dir`. A folder that does not exist yet is
    /// a game without saves, not an error.
    pub fn read(&self, dir: &Path, prefix: &str) -> Result<(Vec<ArchiveEntry>, f64, String), String> {
        let mut entries = Vec::new();
        let (mut newest, mut total) = (0f64, 0u64);
        let mut stack = vec![(dir.to_path_buf(), String::new())];
        while let Some((path, rel)) = stack.pop() {
            let Ok(read) = fs::read_dir(&path) else { continue };
            let mut items: Vec<_> = read.flatten().collect();
            items.sort_by_key(fs::DirEntry::file_name);
            for item in items {
                let name = item.file_name().to_string_lossy().into_owned();
                let kind = item.file_type().map_err(|e| e.to_string())?;
                let rel_name = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                if kind.is_symlink() {
                    return Err(format!("a symbolic link inside the save folder: {rel_name}"));
                }
                if kind.is_dir() {
                    stack.push((item.path(), rel_name));
                } else if kind.is_file() && !is_throwaway(&name) {
                    let meta = item.metadata().map_err(|e| e.to_string())?;
                    total = total.saturating_add(meta.len());
                    if entries.len() >= MAX_ENTRIES || total > MAX_TOTAL_BYTES {
                        return Err("the save folder is too large to sync".into());
                    }
                    newest = newest.max(mtime(&meta));
                    let data = fs::read(item.path()).map_err(|e| format!("reading {rel_name}: {e}"))?;
                    entries.push(ArchiveEntry { path: format!("{prefix}{rel_name}"), data });
                }
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((entries, newest, dir.to_string_lossy().into_owned()))
    }

    /// Replace the folder's content with `entries` (names must start with `prefix`). The old folder is kept as
    /// `<folder>.romm-backup[-n]`; a failed swap puts it back.
    pub fn write(&self, dir: &Path, prefix: &str, entries: &[ArchiveEntry]) -> Result<Vec<String>, String> {
        let parent = dir.parent().ok_or("no parent folder")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let staging = dir.with_file_name(format!(
            "{}.romm-new",
            dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        ));
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        let staged: Result<(), String> = entries.iter().try_for_each(|entry| {
            let rel = entry.path.strip_prefix(prefix).ok_or_else(|| format!("{} is outside the save folder", entry.path))?;
            if rel.is_empty() || rel.split('/').any(|c| c.is_empty() || c == "." || c == "..") {
                return Err(format!("unsafe path {}", entry.path));
            }
            let target = staging.join(rel);
            fs::create_dir_all(target.parent().unwrap_or(&staging)).map_err(|e| e.to_string())?;
            fs::write(&target, &entry.data).map_err(|e| format!("writing {rel}: {e}"))
        });
        if let Err(e) = staged {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
        let mut backups = Vec::new();
        let mut aside = None;
        if dir.exists() {
            let backup = backup_name(dir);
            if let Err(e) = fs::rename(dir, &backup) {
                let _ = fs::remove_dir_all(&staging);
                return Err(format!("could not set the old save aside: {e}"));
            }
            backups.push(backup.to_string_lossy().into_owned());
            aside = Some(backup);
        }
        if let Err(e) = fs::rename(&staging, dir) {
            if let Some(backup) = aside {
                let _ = fs::rename(backup, dir);
            }
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("could not put the new save in place: {e}"));
        }
        Ok(backups)
    }

    /// Move the folder aside as `<folder>.romm-backup[-n]`; nothing is deleted.
    pub fn quarantine(&self, dir: &Path) -> Result<Vec<String>, String> {
        if !dir.exists() {
            return Ok(vec![]);
        }
        let backup = backup_name(dir);
        fs::rename(dir, &backup).map_err(|e| e.to_string())?;
        Ok(vec![backup.to_string_lossy().into_owned()])
    }

    /// The folders of `~/.renpy` with what they hold now.
    pub fn renpy_folders(&self) -> BTreeMap<String, FolderStamp> {
        folders_in(&self.home.join(".renpy"))
    }

    /// The folders a Windows game may keep saves in, relative to `steamuser`, with what they hold now.
    pub fn proton_folders(&self, game_dir: &str) -> BTreeMap<String, FolderStamp> {
        let Some(user) = self.steamuser(game_dir) else { return BTreeMap::new() };
        let mut out = BTreeMap::new();
        for (base, depth) in [
            ("AppData/LocalLow", 2),
            ("AppData/Roaming", 1),
            ("AppData/Local", 1),
            ("Documents/My Games", 1),
            ("Documents", 1),
            ("Saved Games", 1),
        ] {
            collect_folders(&user, base, depth, &mut out);
        }
        out
    }

    /// `config.save_directory` of a Ren'Py game, read from its scripts (plain, compiled, or inside an `.rpa`).
    pub fn detect_renpy(&self, game_dir: &str) -> Option<String> {
        let root = Path::new(game_dir);
        let mut game_folders = vec![root.join("game")];
        if let Ok(read) = fs::read_dir(root) {
            let mut subs: Vec<_> = read.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
            subs.sort();
            game_folders.extend(subs.into_iter().map(|s| s.join("game")));
        }
        for game in game_folders.iter().filter(|g| g.is_dir()) {
            if let Some(found) = scan_game_folder(game) {
                return Some(found);
            }
        }
        None
    }
}

fn folders_in(dir: &Path) -> BTreeMap<String, FolderStamp> {
    let mut out = BTreeMap::new();
    let Ok(read) = fs::read_dir(dir) else { return out };
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|t| t.is_dir()) && is_safe_folder(&name) {
            out.insert(name, stamp_of(&entry.path()));
        }
    }
    out
}

fn collect_folders(user: &Path, base: &str, depth: u32, out: &mut BTreeMap<String, FolderStamp>) {
    const NOISE: [&str; 6] = ["Microsoft", "Packages", "Temp", "NVIDIA", "Mozilla", "My Games"];
    fn walk(dir: &Path, rel: String, depth: u32, out: &mut BTreeMap<String, FolderStamp>) {
        let Ok(read) = fs::read_dir(dir) else { return };
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !entry.file_type().is_ok_and(|t| t.is_dir()) || NOISE.contains(&name.as_str()) || name.starts_with('.') {
                continue;
            }
            let rel_name = format!("{rel}/{name}");
            if depth <= 1 {
                if crate::domain::pc_save::is_safe_rel(&rel_name) {
                    out.insert(rel_name, stamp_of(&entry.path()));
                }
            } else {
                walk(&entry.path(), rel_name, depth - 1, out);
            }
        }
    }
    walk(&user.join(base), base.to_string(), depth, out);
}

fn scan_game_folder(game: &Path) -> Option<String> {
    for name in ["options.rpy", "options.rpyc"] {
        if let Some(found) = fs::read(game.join(name)).ok().and_then(|b| script_text(&b)).and_then(|t| find_save_directory(&t)) {
            return Some(found);
        }
    }
    let mut files = Vec::new();
    let mut stack = vec![game.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_dir() => stack.push(path),
                Ok(t) if t.is_file() => files.push(path),
                _ => {}
            }
        }
    }
    files.sort();
    for archive in files.iter().filter(|p| p.extension().is_some_and(|e| e == "rpa")) {
        if let Some(found) = scan_rpa(archive) {
            return Some(found);
        }
    }
    let scripts = files.iter().filter(|p| p.extension().is_some_and(|e| e == "rpy" || e == "rpyc")).take(MAX_SCRIPTS);
    for script in scripts {
        if fs::metadata(script).map_or(true, |m| m.len() > MAX_SCRIPT_FILE) {
            continue;
        }
        if let Some(found) = fs::read(script).ok().and_then(|b| script_text(&b)).and_then(|t| find_save_directory(&t)) {
            return Some(found);
        }
    }
    None
}

fn scan_rpa(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut head = vec![0u8; 128];
    let n = file.read(&mut head).ok()?;
    let line = head[..n].split(|b| *b == b'\n').next()?;
    let offset = std::str::from_utf8(line).ok()?.split_whitespace().nth(1).and_then(|h| u64::from_str_radix(h, 16).ok())?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut header = vec![0u8; line.len() + 1];
    file.read_exact(&mut header).ok()?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut tail = Vec::new();
    (&mut file).take(MAX_SCRIPT_FILE).read_to_end(&mut tail).ok()?;
    // `rpa_index` wants the archive bytes with the index at its offset: rebuild just enough of them.
    let mut view = header;
    view.resize(usize::try_from(offset).ok()?, 0);
    view.extend(tail);
    for entry in rpa_index(&view)?.into_iter().filter(|e| is_options_script(&e.name) && e.length <= MAX_SCRIPT_FILE) {
        file.seek(SeekFrom::Start(entry.offset)).ok()?;
        let mut body = vec![0u8; usize::try_from(entry.length).ok()?.saturating_sub(entry.prefix.len())];
        file.read_exact(&mut body).ok()?;
        let mut bytes = entry.prefix.clone();
        bytes.extend(body);
        if let Some(found) = script_text(&bytes).and_then(|t| find_save_directory(&t)) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> (tempfile::TempDir, PcSaveFiles) {
        let home = tempfile::tempdir().unwrap();
        let f = PcSaveFiles::new(home.path().to_path_buf());
        (home, f)
    }

    fn entry(path: &str, data: &str) -> ArchiveEntry {
        ArchiveEntry { path: path.into(), data: data.as_bytes().to_vec() }
    }

    #[test]
    fn read_returns_prefixed_sorted_entries_without_throwaways() {
        let (home, f) = files();
        let dir = f.renpy_dir("Game-1").unwrap();
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("persistent"), "p").unwrap();
        fs::write(dir.join("1-1-LT1.save"), "s").unwrap();
        fs::write(dir.join("sub/a.save"), "a").unwrap();
        fs::write(dir.join("persistent.new"), "x").unwrap();
        fs::write(dir.join("x.tmp"), "x").unwrap();
        let (entries, newest, path) = f.read(&dir, "renpy/Game-1/").unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, ["renpy/Game-1/1-1-LT1.save", "renpy/Game-1/persistent", "renpy/Game-1/sub/a.save"]);
        assert!(newest > 0.0 && path.ends_with(".renpy/Game-1"));
        assert!(f.read(&home.path().join("nothing"), "renpy/x/").unwrap().0.is_empty());
    }

    #[test]
    fn a_symlink_in_the_save_fails_the_read() {
        let (_h, f) = files();
        let dir = f.renpy_dir("G").unwrap();
        fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.join("link")).unwrap();
        assert!(f.read(&dir, "renpy/G/").is_err());
    }

    #[test]
    fn write_swaps_atomically_and_keeps_every_old_save() {
        let (_h, f) = files();
        let dir = f.renpy_dir("G").unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("old.save"), "old").unwrap();
        let backups = f.write(&dir, "renpy/G/", &[entry("renpy/G/new.save", "new"), entry("renpy/G/d/x", "x")]).unwrap();
        assert_eq!(fs::read(dir.join("new.save")).unwrap(), b"new");
        assert!(!dir.join("old.save").exists());
        assert_eq!(fs::read(Path::new(&backups[0]).join("old.save")).unwrap(), b"old");
        assert!(backups[0].ends_with("G.romm-backup"));
        let again = f.write(&dir, "renpy/G/", &[entry("renpy/G/n2", "2")]).unwrap();
        assert!(again[0].ends_with("G.romm-backup-1"));
        assert!(!dir.with_file_name("G.romm-new").exists());
    }

    #[test]
    fn write_into_a_missing_folder_just_creates_it_and_refuses_foreign_or_unsafe_entries() {
        let (_h, f) = files();
        let dir = f.renpy_dir("Fresh").unwrap();
        assert!(f.write(&dir, "renpy/Fresh/", &[entry("renpy/Fresh/a", "1")]).unwrap().is_empty());
        assert!(f.write(&dir, "renpy/Fresh/", &[entry("renpy/Other/a", "1")]).is_err());
        assert!(f.write(&dir, "renpy/Fresh/", &[entry("renpy/Fresh/../x", "1")]).is_err());
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"1", "a refused write leaves the save alone");
        assert!(!dir.with_file_name("Fresh.romm-new").exists());
    }

    #[test]
    fn quarantine_moves_aside_and_never_deletes() {
        let (_h, f) = files();
        let dir = f.renpy_dir("G").unwrap();
        assert!(f.quarantine(&dir).unwrap().is_empty());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("s"), "1").unwrap();
        let b = f.quarantine(&dir).unwrap();
        assert!(!dir.exists() && Path::new(&b[0]).join("s").exists());
    }

    #[test]
    fn folders_listing_skips_backups_and_unsafe_names() {
        let (home, f) = files();
        for d in ["Game-1", "Other-2", "Game-1.romm-backup", ".hidden"] {
            fs::create_dir_all(home.path().join(".renpy").join(d)).unwrap();
        }
        fs::write(home.path().join(".renpy/Game-1/persistent"), "p").unwrap();
        let folders = f.renpy_folders();
        assert_eq!(folders.keys().cloned().collect::<Vec<_>>(), ["Game-1", "Other-2"]);
        assert_eq!(folders["Game-1"].files, 1);
    }

    #[test]
    fn proton_folders_are_found_below_steamuser_and_resolve_safely() {
        let (_h, f) = files();
        let game = "/g/Games/Foo";
        let user = PathBuf::from("/g/Games/.prefixes/Foo/pfx/drive_c/users/steamuser");
        assert_eq!(f.proton_dir(game, "AppData/LocalLow/Co/Prod"), Some(user.join("AppData/LocalLow/Co/Prod")));
        assert_eq!(f.proton_dir(game, "../x"), None);
        let root = tempfile::tempdir().unwrap();
        let game = format!("{}/Games/Foo", root.path().display());
        assert!(!f.prefix_ready(&game));
        let user = root.path().join("Games/.prefixes/Foo/pfx/drive_c/users/steamuser");
        fs::create_dir_all(user.join("AppData/LocalLow/Co/Prod")).unwrap();
        fs::create_dir_all(user.join("AppData/Roaming/Microsoft")).unwrap();
        fs::create_dir_all(user.join("AppData/Roaming/Engine")).unwrap();
        fs::write(user.join("AppData/LocalLow/Co/Prod/save.dat"), "1").unwrap();
        assert!(f.prefix_ready(&game));
        let found = f.proton_folders(&game);
        assert_eq!(found.keys().cloned().collect::<Vec<_>>(), ["AppData/LocalLow/Co/Prod", "AppData/Roaming/Engine"]);
    }

    #[test]
    fn the_save_directory_is_found_in_options_compiled_scripts_and_rpa_archives() {
        use std::io::Write;
        let (home, f) = files();
        let game = home.path().join("Games/G");
        fs::create_dir_all(game.join("game")).unwrap();
        assert_eq!(f.detect_renpy(&game.to_string_lossy()), None);
        fs::write(game.join("game/options.rpy"), "define config.save_directory = \"Plain-1\"\n").unwrap();
        assert_eq!(f.detect_renpy(&game.to_string_lossy()).as_deref(), Some("Plain-1"));
        fs::remove_file(game.join("game/options.rpy")).unwrap();
        // A compiled script one folder deeper (the archive had a wrapper folder next to extra files).
        let wrapped = home.path().join("Games/W/Wrapper-pc/game");
        fs::create_dir_all(&wrapped).unwrap();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(b"config.save_directory = \"Compiled-2\"").unwrap();
        let body = z.finish().unwrap();
        let mut rpyc = b"RENPY RPC2".to_vec();
        rpyc.extend(1u32.to_le_bytes());
        rpyc.extend(34u32.to_le_bytes()); // after the header and two 12-byte slot records
        rpyc.extend((body.len() as u32).to_le_bytes());
        rpyc.extend([0u8; 12]);
        rpyc.extend(&body);
        fs::write(wrapped.join("script.rpyc"), &rpyc).unwrap();
        assert_eq!(f.detect_renpy(&home.path().join("Games/W").to_string_lossy()).as_deref(), Some("Compiled-2"));
        // Inside an .rpa archive.
        use serde_pickle::{HashableValue as H, Value as V};
        let rpa_game = home.path().join("Games/R/game");
        fs::create_dir_all(&rpa_game).unwrap();
        let key = 0x11i64;
        let mut archive = Vec::new();
        let header_len = format!("RPA-3.0 {:016x} {:08x}\n", 0, key).len();
        let data_at = header_len;
        archive.resize(header_len, 0);
        archive.extend(&rpyc);
        let index_at = archive.len();
        let entry = V::List(vec![V::Tuple(vec![V::I64(data_at as i64 ^ key), V::I64(rpyc.len() as i64 ^ key), V::Bytes(vec![])])]);
        let dict = V::Dict([(H::String("options.rpyc".into()), entry)].into_iter().collect());
        let pickled = serde_pickle::value_to_vec(&dict, serde_pickle::SerOptions::new().proto_v2()).unwrap();
        let mut idx = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        idx.write_all(&pickled).unwrap();
        archive.extend(idx.finish().unwrap());
        let header = format!("RPA-3.0 {index_at:016x} {key:08x}\n");
        archive[..header.len()].copy_from_slice(header.as_bytes());
        fs::write(rpa_game.join("scripts.rpa"), &archive).unwrap();
        assert_eq!(f.detect_renpy(&home.path().join("Games/R").to_string_lossy()).as_deref(), Some("Compiled-2"));
    }
}
