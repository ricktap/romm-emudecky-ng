//! Steam Input layout files for PC game tiles (ADR-0024): copies a template layout to
//! `<Steam>/steamapps/common/Steam Controller Configs/<steamid32>/config/<key>/controller_neptune.vdf`.
//!
//! The Steam folder and user id are read from the machine, never assumed. The template is a layout the user already
//! has working (`TEMPLATE_KEY`) unless the plugin ships `defaults/controller_neptune_pc.vdf`.

use std::path::{Path, PathBuf};

use crate::domain::pc_controller::{LAYOUT_FILE, is_safe_key, rewrite_template};
use crate::services::ports::ControllerLayouts;

/// The layout the brief's hand installs were made from.
pub const TEMPLATE_KEY: &str = "paprika trainer";
const BUNDLED_TEMPLATE: &str = "defaults/controller_neptune_pc.vdf";

pub struct SteamControllerLayouts {
    user_home: PathBuf,
    plugin_dir: PathBuf,
}

impl SteamControllerLayouts {
    pub fn new(user_home: &Path, plugin_dir: &Path) -> Self {
        Self { user_home: user_home.to_path_buf(), plugin_dir: plugin_dir.to_path_buf() }
    }

    fn steam_root(&self) -> Option<PathBuf> {
        [".local/share/Steam", ".steam/steam"].iter().map(|p| self.user_home.join(p)).find(|p| p.is_dir())
    }

    /// `<Steam>/steamapps/common/Steam Controller Configs/<steamid32>/config` for the one signed-in Steam user.
    fn config_dir(&self) -> Option<PathBuf> {
        let root = self.steam_root()?;
        let mut ids: Vec<String> = std::fs::read_dir(root.join("userdata"))
            .ok()?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && n != "0")
            .collect();
        ids.sort();
        // Several Steam accounts on one machine: which one is playing is unknown, so do not guess.
        let [id] = ids.as_slice() else { return None };
        Some(root.join("steamapps/common/Steam Controller Configs").join(id).join("config"))
    }

    fn template(&self, config: &Path) -> Option<String> {
        let bundled = self.plugin_dir.join(BUNDLED_TEMPLATE);
        std::fs::read_to_string(&bundled)
            .or_else(|_| std::fs::read_to_string(config.join(TEMPLATE_KEY).join(format!("{LAYOUT_FILE}.vdf"))))
            .ok()
    }
}

impl ControllerLayouts for SteamControllerLayouts {
    fn install(&self, key: &str) -> std::io::Result<Option<String>> {
        if !is_safe_key(key) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "unsafe layout name"));
        }
        let Some(config) = self.config_dir() else { return Ok(None) };
        let Some(template) = self.template(&config) else { return Ok(None) };
        let folder = config.join(key);
        std::fs::create_dir_all(&folder)?;
        let target = folder.join(format!("{LAYOUT_FILE}.vdf"));
        let tmp = folder.join(format!("{LAYOUT_FILE}.vdf.tmp"));
        std::fs::write(&tmp, rewrite_template(&template, key))?;
        std::fs::rename(&tmp, &target)?;
        Ok(Some(crate::domain::pc_controller::config_url(key)))
    }

    fn remove(&self, key: &str) -> std::io::Result<()> {
        if !is_safe_key(key) || key == TEMPLATE_KEY {
            return Ok(());
        }
        let Some(config) = self.config_dir() else { return Ok(()) };
        match std::fs::remove_dir_all(config.join(key)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steam(home: &Path, users: &[&str]) -> PathBuf {
        let root = home.join(".local/share/Steam");
        for u in users {
            std::fs::create_dir_all(root.join("userdata").join(u)).unwrap();
        }
        root.join("steamapps/common/Steam Controller Configs/8608451/config")
    }

    fn layouts(home: &Path) -> SteamControllerLayouts {
        SteamControllerLayouts::new(home, &home.join("plugin"))
    }

    #[test]
    fn copies_the_users_template_under_the_new_key() {
        let home = tempfile::tempdir().unwrap();
        let config = steam(home.path(), &["8608451", "0"]);
        std::fs::create_dir_all(config.join("paprika trainer")).unwrap();
        std::fs::write(config.join("paprika trainer/controller_neptune.vdf"), "\"url\" \"usercloud://paprika trainer/controller_neptune\"").unwrap();
        let url = layouts(home.path()).install("project possible").unwrap();
        assert_eq!(url.as_deref(), Some("usercloud://project possible/controller_neptune"));
        let written = std::fs::read_to_string(config.join("project possible/controller_neptune.vdf")).unwrap();
        assert!(written.contains("usercloud://project possible/"));
        assert!(!config.join("project possible/controller_neptune.vdf.tmp").exists());
        layouts(home.path()).remove("project possible").unwrap();
        assert!(!config.join("project possible").exists());
        assert!(config.join("paprika trainer").exists(), "the template is never removed");
        layouts(home.path()).remove("paprika trainer").unwrap();
        assert!(config.join("paprika trainer").exists());
    }

    #[test]
    fn a_shipped_template_wins_over_the_users() {
        let home = tempfile::tempdir().unwrap();
        let config = steam(home.path(), &["8608451"]);
        std::fs::create_dir_all(home.path().join("plugin/defaults")).unwrap();
        std::fs::write(home.path().join("plugin/defaults/controller_neptune_pc.vdf"), "usercloud://x/controller_neptune bundled").unwrap();
        layouts(home.path()).install("g").unwrap();
        assert!(std::fs::read_to_string(config.join("g/controller_neptune.vdf")).unwrap().contains("bundled"));
    }

    #[test]
    fn nothing_is_written_without_a_template_a_steam_folder_or_one_clear_user() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(layouts(home.path()).install("g").unwrap(), None);
        let config = steam(home.path(), &["8608451"]);
        assert_eq!(layouts(home.path()).install("g").unwrap(), None, "no template");
        assert!(!config.join("g").exists());
        let home2 = tempfile::tempdir().unwrap();
        steam(home2.path(), &["111", "222"]);
        assert_eq!(layouts(home2.path()).install("g").unwrap(), None, "two accounts");
    }

    #[test]
    fn hostile_keys_are_refused() {
        let home = tempfile::tempdir().unwrap();
        steam(home.path(), &["8608451"]);
        assert!(layouts(home.path()).install("../../etc").is_err());
        assert!(layouts(home.path()).remove("../x").is_ok());
    }
}
