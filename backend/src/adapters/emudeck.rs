//! Host facts the download and launch flows need: EmuDeck's storage roots
//! (`~/.config/EmuDeck/settings.json`), the RomM platform → system map
//! (`config.json` shipped with the plugin), the located emulator-table
//! executables, and the system clock.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::domain::download_failure::iso_from_epoch;
use crate::domain::emudeck_health::{ConfigRead, EmuDeckHealth, classify};
use crate::domain::emulator_table::table_for;
use crate::services::ports::{Clock, EmuDeckPaths, EmulatorLocator, SystemResolver};

const EMULATION_DIR: &str = "Emulation";
const CONFIG_TTL: Duration = Duration::from_secs(30);

/// Reads `storagePath` from EmuDeck's `settings.json` (cached for 30 s) and checks that `<storagePath>/Emulation`
/// is there (never cached: an ejected SD card must show at once). There is no fallback to `~/Emulation`: when the
/// config cannot be used, [`EmuDeckPaths::health`] says why and the services refuse to write.
pub struct EmuDeckSettingsPaths {
    user_home: PathBuf,
    cache: Mutex<Option<(Instant, ConfigRead)>>,
}

impl EmuDeckSettingsPaths {
    pub fn new(user_home: &Path) -> Self {
        Self {
            user_home: user_home.to_path_buf(),
            cache: Mutex::new(None),
        }
    }

    pub fn config_path(&self) -> PathBuf {
        self.user_home.join(".config/EmuDeck/settings.json")
    }

    fn read_config(&self) -> ConfigRead {
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((at, value)) = cache.as_ref()
            && at.elapsed() < CONFIG_TTL
        {
            return value.clone();
        }
        let raw = match std::fs::read(self.config_path()) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // The pre-install state; look again next time.
                *cache = None;
                return ConfigRead::Absent;
            }
            Err(e) => {
                tracing::warn!("Failed to read EmuDeck config at {}: {e}", self.config_path().display());
                *cache = None;
                return ConfigRead::Unreadable;
            }
        };
        let value = match serde_json::from_slice::<Value>(&raw) {
            Ok(config) => match config
                .get("storagePath")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                Some(s) => ConfigRead::Storage(expand(s, &self.user_home)),
                None => ConfigRead::Invalid,
            },
            Err(e) => {
                tracing::warn!("Failed to parse EmuDeck config at {}: {e}", self.config_path().display());
                ConfigRead::Unreadable
            }
        };
        *cache = Some((Instant::now(), value.clone()));
        value
    }

    /// `<storagePath>/Emulation/<sub>`; when no storage path is known the path is rooted at `~/Emulation` **only so a
    /// caller that ignores [`EmuDeckPaths::health`] still gets a well-formed value** — it is never created.
    fn under_emulation(&self, sub: &str) -> String {
        let root = match self.read_config() {
            ConfigRead::Storage(storage) => PathBuf::from(storage).join(EMULATION_DIR),
            _ => self.user_home.join(EMULATION_DIR),
        };
        root.join(sub).to_string_lossy().into_owned()
    }
}

/// Expand `$VAR` / `${VAR}` from the environment, then a leading `~`.
fn expand(raw: &str, home: &Path) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let (name, consumed) = if let Some(inner) = after.strip_prefix('{') {
            match inner.find('}') {
                Some(end) => (&inner[..end], end + 2),
                None => ("", 0),
            }
        } else {
            let end = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            (&after[..end], end)
        };
        match std::env::var(name).ok().filter(|_| !name.is_empty()) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&rest[i..i + 1 + consumed]),
        }
        rest = &after[consumed..];
    }
    out.push_str(rest);
    if out == "~" {
        return home.to_string_lossy().into_owned();
    }
    if let Some(tail) = out.strip_prefix("~/") {
        return home.join(tail).to_string_lossy().into_owned();
    }
    out
}

impl EmuDeckPaths for EmuDeckSettingsPaths {
    fn roms_path(&self) -> String {
        self.under_emulation("roms")
    }
    fn bios_path(&self) -> String {
        self.under_emulation("bios")
    }
    fn health(&self) -> EmuDeckHealth {
        let read = self.read_config();
        let root_exists = match &read {
            ConfigRead::Storage(storage) => Path::new(storage).join(EMULATION_DIR).is_dir(),
            _ => false,
        };
        classify(&read, root_exists)
    }
    fn storage_path(&self) -> Option<String> {
        match self.read_config() {
            ConfigRead::Storage(storage) => Some(storage),
            _ => None,
        }
    }
}

/// `platform_map` from the plugin's `config.json` (plugin root, else
/// `defaults/`); unmapped slugs pass through verbatim.
pub struct PlatformMap {
    map: HashMap<String, String>,
}

impl PlatformMap {
    pub fn load(plugin_dir: &Path) -> Self {
        let root = plugin_dir.join("config.json");
        let path = if root.exists() {
            root
        } else {
            plugin_dir.join("defaults/config.json")
        };
        let map = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("platform_map").and_then(Value::as_object).cloned())
            .map(|m| {
                m.into_iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                    .collect()
            })
            .unwrap_or_else(|| {
                tracing::warn!("Failed to load platform_map from {}", path.display());
                HashMap::new()
            });
        Self { map }
    }
}

impl SystemResolver for PlatformMap {
    fn resolve_system(&self, platform_slug: &str, platform_fs_slug: Option<&str>) -> String {
        if let Some(s) = self.map.get(platform_slug) {
            return s.clone();
        }
        if let Some(s) = platform_fs_slug.filter(|s| !s.is_empty()).and_then(|f| self.map.get(f)) {
            return s.clone();
        }
        platform_slug.to_string()
    }
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Case-insensitive glob over one name: `*` and `?` wildcards.
fn glob_match(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|i| glob_match(rest, &name[i..])),
        Some(('?', rest)) => !name.is_empty() && glob_match(rest, &name[1..]),
        Some((c, rest)) => name.first() == Some(c) && glob_match(rest, &name[1..]),
    }
}

/// Finds table emulators under the user's home (never a hardcoded `/home/deck`).
pub struct HomeEmulatorLocator {
    user_home: PathBuf,
}

impl HomeEmulatorLocator {
    pub fn new(user_home: &Path) -> Self {
        Self {
            user_home: user_home.to_path_buf(),
        }
    }

    fn match_component(parent: &Path, component: &str) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(parent) else {
            return Vec::new();
        };
        let wanted: Vec<char> = component.to_lowercase().chars().collect();
        let mut names: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| glob_match(&wanted, &n.to_lowercase().chars().collect::<Vec<_>>()))
            .collect();
        names.sort();
        names.into_iter().map(|n| parent.join(n)).collect()
    }

    /// The executable path of the emulator matching `glob`, if installed.
    pub fn locate(&self, glob: &str) -> Option<String> {
        if self.user_home.as_os_str().is_empty() {
            return None;
        }
        let mut candidates = vec![self.user_home.clone()];
        for component in glob.split('/').filter(|c| !c.is_empty()) {
            candidates = candidates
                .iter()
                .flat_map(|p| Self::match_component(p, component))
                .collect();
            if candidates.is_empty() {
                return None;
            }
        }
        candidates
            .into_iter()
            .find(|p| is_executable_file(p))
            .map(|p| p.to_string_lossy().into_owned())
    }
}

impl EmulatorLocator for HomeEmulatorLocator {
    fn installed(&self, system: &str) -> HashMap<String, String> {
        table_for(Some(system))
            .iter()
            .filter_map(|e| self.locate(e.locate_glob).map(|p| (e.emulator_id.to_string(), p)))
            .collect()
    }

    fn is_executable(&self, path: &str) -> bool {
        is_executable_file(Path::new(path))
    }
}

impl crate::services::ports::ProtonLocator for HomeEmulatorLocator {
    fn proton(&self) -> Option<(String, String)> {
        if self.user_home.as_os_str().is_empty() {
            return None;
        }
        let roots = [
            self.user_home.join(".local/share/Steam"),
            self.user_home.join(".steam/steam"),
            self.user_home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        ];
        for root in roots.iter().filter(|r| r.is_dir()) {
            // Valve's Proton first (Experimental is the one the games are known to work with), then any other
            // build the user installed, newest name last.
            let mut found: Vec<(u8, String, PathBuf)> = Vec::new();
            for (dir, rank) in [(root.join("steamapps/common"), 1u8), (root.join("compatibilitytools.d"), 0u8)] {
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let script = entry.path().join("proton");
                    if name.to_ascii_lowercase().contains("proton") && is_executable_file(&script) {
                        let rank = if name == "Proton - Experimental" { 2 } else { rank };
                        found.push((rank, name, script));
                    }
                }
            }
            found.sort();
            if let Some((_, _, script)) = found.pop() {
                return Some((script.to_string_lossy().into_owned(), root.to_string_lossy().into_owned()));
            }
        }
        None
    }
}

/// The real clock.
pub struct SystemClock;

impl Default for SystemClock {
    fn default() -> Self {
        Self
    }
}

impl Clock for SystemClock {
    fn epoch_seconds(&self)->f64 {std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64()}
    fn now_iso(&self) -> String {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        iso_from_epoch(secs)
    }
    fn monotonic(&self) -> f64 {
        // Boot-relative CLOCK_MONOTONIC pauses during suspend and survives a
        // backend restart, matching Python time.monotonic's persisted marker.
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        let result = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        if result == 0 { ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9 } else { f64::NAN }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exe(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn storage_path_and_fallback() {
        let home = tempfile::tempdir().unwrap();
        let p = EmuDeckSettingsPaths::new(home.path());
        assert_eq!(p.roms_path(), format!("{}/Emulation/roms", home.path().display()));
        std::fs::create_dir_all(home.path().join(".config/EmuDeck")).unwrap();
        std::fs::write(p.config_path(), r#"{"storagePath": "/run/media/mmcblk0p1"}"#).unwrap();
        assert_eq!(p.roms_path(), "/run/media/mmcblk0p1/Emulation/roms");
        assert_eq!(p.bios_path(), "/run/media/mmcblk0p1/Emulation/bios");
        // Cached for the TTL even after the file changes.
        std::fs::write(p.config_path(), r#"{"storagePath": "/elsewhere"}"#).unwrap();
        assert_eq!(p.roms_path(), "/run/media/mmcblk0p1/Emulation/roms");
        let fresh = EmuDeckSettingsPaths::new(home.path());
        assert_eq!(fresh.roms_path(), "/elsewhere/Emulation/roms");
        std::fs::write(fresh.config_path(), b"{broken").unwrap();
        let broken = EmuDeckSettingsPaths::new(home.path());
        assert_eq!(broken.roms_path(), format!("{}/Emulation/roms", home.path().display()));
        std::fs::write(fresh.config_path(), r#"{"storagePath": "  "}"#).unwrap();
        let blank = EmuDeckSettingsPaths::new(home.path());
        assert_eq!(blank.bios_path(), format!("{}/Emulation/bios", home.path().display()));
    }

    #[test]
    fn health_names_every_state_and_never_falls_back_to_the_home_folder() {
        let home = tempfile::tempdir().unwrap();
        let config_dir = home.path().join(".config/EmuDeck");
        // No settings file at all: absent, and nothing to write to.
        let none = EmuDeckSettingsPaths::new(home.path());
        assert_eq!(none.health(), EmuDeckHealth::Absent);
        assert_eq!(none.storage_path(), None);
        // The home folder's own Emulation/ does not make it healthy.
        std::fs::create_dir_all(home.path().join("Emulation")).unwrap();
        assert_eq!(EmuDeckSettingsPaths::new(home.path()).health(), EmuDeckHealth::Absent);

        std::fs::create_dir_all(&config_dir).unwrap();
        let settings = config_dir.join("settings.json");
        std::fs::write(&settings, b"{broken").unwrap();
        assert_eq!(EmuDeckSettingsPaths::new(home.path()).health(), EmuDeckHealth::Unreadable);
        std::fs::write(&settings, r#"{"storagePath": "  "}"#).unwrap();
        assert_eq!(EmuDeckSettingsPaths::new(home.path()).health(), EmuDeckHealth::Invalid);
        std::fs::write(&settings, r#"{"other": 1}"#).unwrap();
        assert_eq!(EmuDeckSettingsPaths::new(home.path()).health(), EmuDeckHealth::Invalid);

        let sd = home.path().join("sd");
        std::fs::write(&settings, format!(r#"{{"storagePath": "{}"}}"#, sd.display())).unwrap();
        let p = EmuDeckSettingsPaths::new(home.path());
        assert_eq!(p.health(), EmuDeckHealth::RootMissing, "the card is out");
        assert_eq!(p.storage_path().as_deref(), sd.to_str());
        std::fs::create_dir_all(sd.join("Emulation")).unwrap();
        assert_eq!(p.health(), EmuDeckHealth::Ok, "the card is back — the root check is never cached");
        std::fs::remove_dir_all(&sd).unwrap();
        assert_eq!(p.health(), EmuDeckHealth::RootMissing, "and gone again");
    }

    #[test]
    fn expansion() {
        let home = Path::new("/home/u");
        assert_eq!(expand("~/x", home), "/home/u/x");
        assert_eq!(expand("~", home), "/home/u");
        assert_eq!(expand("/plain", home), "/plain");
        assert_eq!(expand("$NOPE_UNSET_VAR/x", home), "$NOPE_UNSET_VAR/x");
        let path = std::env::var("PATH").unwrap();
        assert_eq!(expand("${PATH}", home), path);
        assert_eq!(expand("$PATH!", home), format!("{path}!"));
        assert_eq!(expand("${unclosed", home), "${unclosed");
    }

    #[test]
    fn platform_map() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("defaults")).unwrap();
        std::fs::write(
            dir.path().join("defaults/config.json"),
            r#"{"platform_map": {"nintendo-switch": "switch", "gba": "gba"}}"#,
        )
        .unwrap();
        let m = PlatformMap::load(dir.path());
        assert_eq!(m.resolve_system("nintendo-switch", None), "switch");
        assert_eq!(m.resolve_system("x", Some("gba")), "gba");
        assert_eq!(m.resolve_system("unmapped", Some("")), "unmapped");
        let empty = PlatformMap::load(&dir.path().join("missing"));
        assert_eq!(empty.resolve_system("switch", None), "switch");
    }

    #[test]
    fn locates_emulators_case_insensitively() {
        let home = tempfile::tempdir().unwrap();
        let loc = HomeEmulatorLocator::new(home.path());
        assert!(loc.installed("switch").is_empty());
        exe(&home.path().join("applications/eden-v0.1.AppImage"));
        exe(&home.path().join("Applications/publish/Ryujinx.sh"));
        std::fs::write(home.path().join("Applications/yuzu.AppImage"), b"not executable").ok();
        let found = loc.installed("switch");
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found["eden"].ends_with("eden-v0.1.AppImage"));
        assert!(found["ryujinx"].ends_with("publish/Ryujinx.sh"));
        assert!(loc.is_executable(&found["eden"]));
        assert!(!loc.is_executable("/nonexistent"));
        assert!(loc.installed("psx").is_empty());
        assert!(HomeEmulatorLocator::new(Path::new("")).locate("Applications/x").is_none());
        let c: Vec<char> = "a*b?".chars().collect();
        assert!(glob_match(&c, &"axxbz".chars().collect::<Vec<_>>()));
        assert!(!glob_match(&c, &"ab".chars().collect::<Vec<_>>()));
    }

    #[test]
    fn clock() {
        let c = SystemClock::default();
        assert!(c.now_iso().ends_with("+00:00"));
        assert!(c.monotonic() >= 0.0);
        let a=c.monotonic();let b=SystemClock::default().monotonic();
        assert!(b>=a && b-a<1.0,"new clock instances share the boot-relative counter");
    }
}

/// Process-unique run/preview identities; generated only at the adapter boundary.
#[derive(Default)]
pub struct SyncRuntime {counter:std::sync::atomic::AtomicU64}
impl crate::services::ports::SyncIds for SyncRuntime {
    fn next_id(&self)->String {
        let n=self.counter.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
        let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        format!("{now:x}-{:x}-{n:x}",std::process::id())
    }
}
#[async_trait::async_trait]
impl crate::services::ports::SyncSleeper for SyncRuntime {
    async fn sleep(&self,seconds:f64) {tokio::time::sleep(std::time::Duration::from_secs_f64(seconds)).await;}
}
