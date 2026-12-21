//! The `LocalSaves` port over both kinds of games: Switch emulators' save folders and PC games' save folders
//! (ADR-0023, ADR-0024). A request that names a PC location goes to [`PcSaveFiles`], anything else to the Switch side.

use std::collections::BTreeMap;
use std::path::Path;

use async_trait::async_trait;

use crate::adapters::pc_save_files::PcSaveFiles;
use crate::adapters::switch_saves::SwitchSaves;
use crate::domain::{
    save_archive::ArchiveEntry,
    switch_save::{FolderStamp, ProfileInfo, TitleId},
};
use crate::services::saves::{LocalError, LocalRead, LocalRequest, LocalSaves, PcSaveLocator};

pub struct RoutingSaves {
    switch: SwitchSaves,
    pc: PcSaveFiles,
}

impl RoutingSaves {
    pub fn new(switch: SwitchSaves, pc: PcSaveFiles) -> Self {
        Self { switch, pc }
    }
}

fn is_pc_emulator(emulator: &str) -> bool {
    matches!(emulator, "renpy" | "proton")
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, LocalError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| LocalError::Io(e.to_string()))?.map_err(LocalError::Io)
}

#[async_trait]
impl LocalSaves for RoutingSaves {
    async fn profiles(&self, emulator: &str) -> Result<Vec<ProfileInfo>, LocalError> {
        if is_pc_emulator(emulator) { Ok(Vec::new()) } else { self.switch.profiles(emulator).await }
    }

    async fn read(&self, req: &LocalRequest) -> Result<LocalRead, LocalError> {
        let Some(loc) = req.pc.clone() else { return self.switch.read(req).await };
        let files = self.pc.clone();
        let (entries, newest_mtime, path) = blocking(move || files.read(Path::new(&loc.dir), &loc.prefix)).await?;
        Ok(LocalRead { entries, newest_mtime, path })
    }

    async fn write(&self, req: &LocalRequest, entries: &[ArchiveEntry]) -> Result<Vec<String>, LocalError> {
        let Some(loc) = req.pc.clone() else { return self.switch.write(req, entries).await };
        let (files, entries) = (self.pc.clone(), entries.to_vec());
        blocking(move || files.write(Path::new(&loc.dir), &loc.prefix, &entries)).await
    }

    async fn quarantine(&self, req: &LocalRequest) -> Result<Vec<String>, LocalError> {
        let Some(loc) = req.pc.clone() else { return self.switch.quarantine(req).await };
        let files = self.pc.clone();
        blocking(move || files.quarantine(Path::new(&loc.dir))).await
    }

    async fn snapshot(&self, emulator: &str) -> Result<BTreeMap<TitleId, FolderStamp>, LocalError> {
        if is_pc_emulator(emulator) { Ok(BTreeMap::new()) } else { self.switch.snapshot(emulator).await }
    }
}

#[async_trait]
impl PcSaveLocator for PcSaveFiles {
    async fn renpy_dir(&self, folder: &str) -> Option<String> {
        self.renpy_dir(folder).map(|p| p.to_string_lossy().into_owned())
    }

    async fn proton_dir(&self, game_dir: &str, rel: &str) -> Option<String> {
        self.proton_dir(game_dir, rel).map(|p| p.to_string_lossy().into_owned())
    }

    async fn prefix_ready(&self, game_dir: &str) -> bool {
        let (files, game_dir) = (self.clone(), game_dir.to_string());
        tokio::task::spawn_blocking(move || files.prefix_ready(&game_dir)).await.unwrap_or(false)
    }

    async fn detect_renpy(&self, game_dir: &str) -> Option<String> {
        let (files, game_dir) = (self.clone(), game_dir.to_string());
        tokio::task::spawn_blocking(move || files.detect_renpy(&game_dir)).await.ok().flatten()
    }

    async fn folders(&self, windows: bool, game_dir: &str) -> BTreeMap<String, FolderStamp> {
        let (files, game_dir) = (self.clone(), game_dir.to_string());
        tokio::task::spawn_blocking(move || if windows { files.proton_folders(&game_dir) } else { files.renpy_folders() })
            .await
            .unwrap_or_default()
    }
}
