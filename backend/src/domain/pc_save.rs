//! Where a PC game keeps its saves and how they appear inside the save archive (ADR-0024, save sync for PC games).
//!
//! Ren'Py writes every save to `<game>/game/saves/` and mirrors it to `~/.renpy/<save_directory>/`; the second place
//! survives a reinstall, so that is the one synced. Proton games keep theirs inside the Wine prefix, under
//! `drive_c/users/steamuser/`, in a folder the user (or the folder that changed during a session) points at.
//! Everything here is pure: the adapters read and write the disk.

use std::io::Read;

use flate2::read::ZlibDecoder;

/// Role (first archive path component) of Ren'Py saves: `renpy/<save_directory>/<file>`.
pub const ROLE_RENPY: &str = "renpy";
/// Role of Proton saves: `proton/<path under steamuser>/<file>`.
pub const ROLE_PROTON: &str = "proton";

/// The user marked this game as keeping its progress somewhere that cannot be synced (the Wine registry).
pub const NOT_SYNCABLE: &str = "none";

/// Largest compiled script that is unpacked while looking for `config.save_directory`.
const MAX_SCRIPT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveRoot {
    /// `~/.renpy/<folder>`.
    Renpy(String),
    /// A folder under the prefix's `drive_c/users/steamuser/`, `/`-separated.
    Proton(String),
    /// Progress lives in the registry (or elsewhere): never synced.
    NotSyncable,
}

fn plain_component(c: &str) -> bool {
    !c.is_empty() && c != "." && c != ".." && !c.contains(['/', '\\', '\0']) && !c.starts_with('.')
}

/// A Ren'Py `save_directory` is one folder name inside `~/.renpy`.
pub fn is_safe_folder(name: &str) -> bool {
    plain_component(name) && !name.contains(".romm-backup")
}

/// A folder under `steamuser`: one or more plain components, never climbing out.
pub fn is_safe_rel(rel: &str) -> bool {
    !rel.is_empty() && rel.split('/').all(plain_component)
}

impl SaveRoot {
    pub fn parse(text: &str) -> Option<SaveRoot> {
        if text == NOT_SYNCABLE {
            return Some(SaveRoot::NotSyncable);
        }
        let (kind, value) = text.split_once(':')?;
        match kind {
            "renpy" if is_safe_folder(value) => Some(SaveRoot::Renpy(value.to_string())),
            "proton" if is_safe_rel(value) => Some(SaveRoot::Proton(value.to_string())),
            _ => None,
        }
    }

    pub fn encode(&self) -> String {
        match self {
            SaveRoot::Renpy(f) => format!("renpy:{f}"),
            SaveRoot::Proton(r) => format!("proton:{r}"),
            SaveRoot::NotSyncable => NOT_SYNCABLE.to_string(),
        }
    }

    /// The archive path prefix every entry of this save carries (ends with `/`); `None` for a root that is not synced.
    pub fn entry_prefix(&self) -> Option<String> {
        match self {
            SaveRoot::Renpy(f) => Some(format!("{ROLE_RENPY}/{f}/")),
            SaveRoot::Proton(r) => Some(format!("{ROLE_PROTON}/{r}/")),
            SaveRoot::NotSyncable => None,
        }
    }

    /// The archive's file name on RomM: stable across devices and made of plain characters.
    pub fn archive_name(&self) -> String {
        let key = match self {
            SaveRoot::Renpy(f) => f.clone(),
            SaveRoot::Proton(r) => r.replace('/', "_"),
            SaveRoot::NotSyncable => String::new(),
        };
        let clean: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
        format!("{clean}.zip")
    }
}

/// Files that are never part of a save: editor and Ren'Py staging leftovers.
pub fn is_throwaway(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".tmp") || lower.ends_with(".new") || lower.contains(".romm-backup")
}

/// `config.save_directory = "<value>"` from script source text (a `.rpy`, or the plain-text code inside a `.rpyc`).
pub fn find_save_directory(text: &[u8]) -> Option<String> {
    const KEY: &[u8] = b"config.save_directory";
    let mut from = 0;
    while let Some(at) = find(&text[from..], KEY) {
        let mut i = from + at + KEY.len();
        from = i;
        while text.get(i).is_some_and(|b| b.is_ascii_whitespace()) {
            i += 1;
        }
        if text.get(i) != Some(&b'=') || text.get(i + 1) == Some(&b'=') {
            continue;
        }
        i += 1;
        while text.get(i).is_some_and(|b| b.is_ascii_whitespace()) {
            i += 1;
        }
        let Some(&quote) = text.get(i).filter(|q| **q == b'"' || **q == b'\'') else { continue };
        let rest = &text[i + 1..];
        let end = rest.iter().position(|b| *b == quote)?;
        let value = std::str::from_utf8(&rest[..end]).ok()?;
        if is_safe_folder(value) {
            return Some(value.to_string());
        }
    }
    None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn inflate(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    ZlibDecoder::new(bytes).take(MAX_SCRIPT_BYTES).read_to_end(&mut out).ok()?;
    Some(out)
}

/// The text of a compiled script: an RPC2 file is a list of `<III` slot records (slot, start, length) ending at slot
/// 0, slot 1 being the zlib-compressed pickle that holds the code as plain text; an RPC1 file is that zlib stream
/// alone. A `.rpy` is returned as it is.
pub fn script_text(file: &[u8]) -> Option<Vec<u8>> {
    const HEADER: &[u8] = b"RENPY RPC2";
    if !file.starts_with(HEADER) {
        return inflate(file).or_else(|| Some(file.to_vec()));
    }
    let mut at = HEADER.len();
    loop {
        let slot = u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?);
        let start = u32::from_le_bytes(file.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        let length = u32::from_le_bytes(file.get(at + 8..at + 12)?.try_into().ok()?) as usize;
        if slot == 0 {
            return None;
        }
        if slot == 1 {
            return inflate(file.get(start..start.checked_add(length)?)?);
        }
        at += 12;
    }
}

/// One file inside an RPA-3.0 archive: where its bytes are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpaEntry {
    pub name: String,
    pub offset: u64,
    pub length: u64,
    pub prefix: Vec<u8>,
}

/// The index of an RPA-3.0 archive (`RPA-3.0 <index offset hex> <key hex>\n` ... zlib pickle at the offset).
pub fn rpa_index(archive: &[u8]) -> Option<Vec<RpaEntry>> {
    let line_end = archive.iter().position(|b| *b == b'\n')?;
    let header = std::str::from_utf8(&archive[..line_end]).ok()?;
    let mut parts = header.split_whitespace();
    if parts.next()? != "RPA-3.0" {
        return None;
    }
    let offset = usize::from_str_radix(parts.next()?, 16).ok()?;
    let key = i64::from_str_radix(parts.next()?, 16).ok()?;
    let index = inflate(archive.get(offset..)?)?;
    let value = serde_pickle::value_from_slice(&index, serde_pickle::DeOptions::new()).ok()?;
    let serde_pickle::Value::Dict(map) = value else { return None };
    let number = |v: &serde_pickle::Value| match v {
        serde_pickle::Value::I64(n) => Some(*n ^ key),
        _ => None,
    };
    let mut out = Vec::new();
    for (name, parts) in map {
        let (serde_pickle::HashableValue::String(name), serde_pickle::Value::List(parts)) = (name, parts) else { continue };
        let Some(serde_pickle::Value::Tuple(first)) = parts.first() else { continue };
        let (Some(off), Some(len)) = (first.first().and_then(number), first.get(1).and_then(number)) else { continue };
        let prefix = match first.get(2) {
            Some(serde_pickle::Value::Bytes(b)) => b.clone(),
            Some(serde_pickle::Value::String(s)) => s.as_bytes().to_vec(),
            _ => Vec::new(),
        };
        out.push(RpaEntry { name, offset: u64::try_from(off).ok()?, length: u64::try_from(len).ok()?, prefix });
    }
    Some(out)
}

/// Whether an archive member is one of the scripts that normally set `config.save_directory`.
pub fn is_options_script(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    matches!(base, "options.rpy" | "options.rpyc")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn rpc2(code: &[u8]) -> Vec<u8> {
        let body = zlib(code);
        let mut out = b"RENPY RPC2".to_vec();
        let table = out.len() + 12 * 2;
        // slot 1 -> body, then the terminating slot 0.
        out.extend(1u32.to_le_bytes());
        out.extend((table as u32).to_le_bytes());
        out.extend((body.len() as u32).to_le_bytes());
        out.extend([0u8; 12]);
        out.extend(body);
        out
    }

    #[test]
    fn roots_round_trip_and_reject_unsafe_values() {
        for text in ["renpy:Game-1234567", "proton:AppData/LocalLow/Co/Prod", "none"] {
            assert_eq!(SaveRoot::parse(text).unwrap().encode(), text);
        }
        for bad in ["renpy:", "renpy:../x", "renpy:a/b", "renpy:.hidden", "renpy:x.romm-backup", "proton:../x", "proton:/abs", "proton:a/../b", "x:y", "", "renpy"] {
            assert_eq!(SaveRoot::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn prefixes_and_archive_names() {
        let r = SaveRoot::Renpy("Game-1".into());
        assert_eq!(r.entry_prefix().as_deref(), Some("renpy/Game-1/"));
        assert_eq!(r.archive_name(), "Game-1.zip");
        let p = SaveRoot::Proton("AppData/LocalLow/Some Co/Prod".into());
        assert_eq!(p.entry_prefix().as_deref(), Some("proton/AppData/LocalLow/Some Co/Prod/"));
        assert_eq!(p.archive_name(), "AppData_LocalLow_Some_Co_Prod.zip");
        assert_eq!(SaveRoot::NotSyncable.entry_prefix(), None);
    }

    #[test]
    fn throwaways() {
        for n in ["x.tmp", "persistent.new", "A.NEW", "f.romm-backup"] {
            assert!(is_throwaway(n), "{n}");
        }
        for n in ["persistent", "1-1-LT1.save", "log.txt"] {
            assert!(!is_throwaway(n), "{n}");
        }
    }

    #[test]
    fn save_directory_from_source_and_compiled_scripts() {
        assert_eq!(find_save_directory(b"define config.name = \"x\"\ndefine config.save_directory = \"Game-1534326\"\n").as_deref(), Some("Game-1534326"));
        assert_eq!(find_save_directory(b"config.save_directory='Other-9'").as_deref(), Some("Other-9"));
        assert_eq!(find_save_directory(b"config.save_directory == \"x\"\nconfig.save_directory = \"Real\"").as_deref(), Some("Real"));
        assert_eq!(find_save_directory(b"config.save_directory = None"), None);
        assert_eq!(find_save_directory(b"config.save_directory = \"../evil\""), None);
        let text = script_text(&rpc2(b"xx config.save_directory = \"Compiled-7\" yy")).unwrap();
        assert_eq!(find_save_directory(&text).as_deref(), Some("Compiled-7"));
        assert_eq!(script_text(&zlib(b"config.save_directory = \"Old-1\"")).map(|t| find_save_directory(&t)), Some(Some("Old-1".into())));
        assert_eq!(script_text(b"RENPY RPC2\0\0"), None);
    }

    #[test]
    fn rpa_index_is_read_with_the_key_applied() {
        use serde_pickle::{HashableValue as H, Value as V};
        let key: i64 = 0x42;
        let entry = V::List(vec![V::Tuple(vec![V::I64(1000 ^ key), V::I64(20 ^ key), V::Bytes(vec![])])]);
        let dict = V::Dict([(H::String("scripts/options.rpyc".into()), entry)].into_iter().collect());
        let pickled = serde_pickle::value_to_vec(&dict, serde_pickle::SerOptions::new().proto_v2()).unwrap();
        let mut archive = Vec::new();
        let header_len = format!("RPA-3.0 {:016x} {:08x}\n", 0, key).len();
        let index_at = header_len + 50;
        archive.extend(format!("RPA-3.0 {index_at:016x} {key:08x}\n").bytes());
        archive.resize(index_at, 0);
        archive.extend(zlib(&pickled));
        let index = rpa_index(&archive).unwrap();
        assert_eq!(index, vec![RpaEntry { name: "scripts/options.rpyc".into(), offset: 1000, length: 20, prefix: vec![] }]);
        assert!(is_options_script(&index[0].name));
        assert_eq!(rpa_index(b"RPA-2.0 00 00\n"), None);
        assert_eq!(rpa_index(b"junk"), None);
    }
}
