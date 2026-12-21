//! Which drive PC games install to (ADR-0024).
//!
//! The user picks one of the drives that are mounted right now; the choice is remembered by mount point. Nothing is
//! ever installed to a drive that is not mounted: an ejected SD card must not turn into files on internal storage,
//! so [`PcInstallService::resolve_root`] refuses instead of falling back.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::domain::errors::{failure, reason, unknown_failure};
use crate::domain::pc_install::{Drive, DriveKind, candidate_drives, parse_mounts};
use crate::services::ports::{DownloadFiles, KvConfigRepo, MountTable};

/// `kv_config` key of the chosen drive's mount point.
const DRIVE_KEY: &str = "pc_install_drive";

/// Failure `reason`s the frontend shows with a link to the picker.
pub const NO_DRIVE_CHOSEN: &str = "no_install_drive";
pub const DRIVE_MISSING: &str = "install_drive_missing";

pub struct PcInstallConfig {
    pub mounts: Arc<dyn MountTable>,
    pub kv: Arc<dyn KvConfigRepo>,
    pub files: Arc<dyn DownloadFiles>,
    pub home: String,
    /// Mount-point prefixes of removable/extra drives (`EXTERNAL_ROOTS`; tests point it at a temp dir).
    pub external_roots: Vec<String>,
}

pub struct PcInstallService {
    c: PcInstallConfig,
}

impl PcInstallService {
    pub fn new(config: PcInstallConfig) -> Arc<Self> {
        Arc::new(Self { c: config })
    }

    async fn drives(&self) -> Vec<Drive> {
        let text = self.c.mounts.read().unwrap_or_else(|e| {
            tracing::warn!("Could not read the mount table: {e}");
            String::new()
        });
        let mut drives = Vec::new();
        let roots: Vec<&str> = self.c.external_roots.iter().map(String::as_str).collect();
        for drive in candidate_drives(&parse_mounts(&text), &self.c.home, &roots) {
            if self.c.files.is_dir(&drive.mount_point).await {
                drives.push(drive);
            }
        }
        drives
    }

    async fn chosen(&self) -> anyhow::Result<Option<String>> {
        Ok(self.c.kv.get(DRIVE_KEY).await?.filter(|p| !p.is_empty()))
    }

    /// The `get_pc_install_drives` answer: every drive that can be picked with its free space, and the chosen one.
    pub async fn status(&self) -> Value {
        let chosen = match self.chosen().await {
            Ok(chosen) => chosen,
            Err(e) => return unknown_failure(&e),
        };
        let drives = self.drives().await;
        let mut rows = Vec::new();
        for drive in &drives {
            let free = self.c.files.disk_free(&drive.mount_point).await.ok();
            rows.push(json!({
                "path": drive.mount_point,
                "label": drive.label,
                "kind": if drive.kind == DriveKind::Internal { "internal" } else { "external" },
                "free_bytes": free,
                "install_root": drive.install_root(),
            }));
        }
        let available = chosen.as_ref().is_some_and(|c| drives.iter().any(|d| &d.mount_point == c));
        json!({"success": true, "drives": rows, "selected": chosen, "selected_available": available})
    }

    /// `set_pc_install_drive(path)`: remember a drive from the list above. An empty path forgets the choice.
    pub async fn select(&self, path: &str) -> Value {
        if path.is_empty() {
            return match self.c.kv.delete(DRIVE_KEY).await {
                Ok(()) => json!({"success": true}),
                Err(e) => unknown_failure(&e),
            };
        }
        if !self.drives().await.iter().any(|d| d.mount_point == path) {
            return failure("invalid_drive", "That drive is not mounted, or cannot hold games");
        }
        match self.c.kv.set(DRIVE_KEY, path).await {
            Ok(()) => json!({"success": true}),
            Err(e) => {
                tracing::warn!("Could not remember the PC install drive: {e:#}");
                let mut v = unknown_failure(&e);
                v["reason"] = json!(reason::UNKNOWN);
                v
            }
        }
    }

    /// The folder PC games install under (`<drive>/Games`), or the failure that says why there is none.
    pub async fn resolve_root(&self) -> Result<String, Value> {
        let chosen = match self.chosen().await {
            Ok(Some(chosen)) => chosen,
            Ok(None) => return Err(failure(NO_DRIVE_CHOSEN, "Choose a drive for PC games first (Systems tab, PC games)")),
            Err(e) => return Err(unknown_failure(&e)),
        };
        match self.drives().await.into_iter().find(|d| d.mount_point == chosen) {
            Some(drive) => Ok(drive.install_root()),
            None => Err(failure(DRIVE_MISSING, "The drive chosen for PC games is not mounted")),
        }
    }
}
