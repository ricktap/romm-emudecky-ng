//! What a freshly installed PC game still needs from the Steam client (ADR-0024): the tile goes into the user's PC
//! collection and gets the mouse-pad controller layout. Both are Steam-UI calls, so the backend only prepares them
//! (writes the layout file, names the collection) and the frontend applies them.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::domain::errors::unknown_failure;
use crate::domain::pc_controller::layout_key;
use crate::domain::pc_install::is_pc_native;
use crate::services::ports::{ControllerLayouts, KvConfigRepo, LibraryRepo};

/// `kv_config` key of the collection PC tiles are added to.
pub const COLLECTION_KEY: &str = "pc_collection_name";
pub const DEFAULT_COLLECTION: &str = "itch";

pub struct PcFinishConfig {
    pub library: Arc<dyn LibraryRepo>,
    pub kv: Arc<dyn KvConfigRepo>,
    pub layouts: Arc<dyn ControllerLayouts>,
}

pub struct PcFinishService {
    c: PcFinishConfig,
}

impl PcFinishService {
    pub fn new(config: PcFinishConfig) -> Arc<Self> {
        Arc::new(Self { c: config })
    }

    /// The `finish_pc_install(rom_id)` answer. `pc: false` for anything that is not an installed PC game.
    pub async fn finish(&self, rom_id: i64) -> Value {
        let (install, rom) = match (self.c.library.install(rom_id).await, self.c.library.rom(rom_id).await) {
            (Ok(install), Ok(rom)) => (install, rom),
            (Err(e), _) | (_, Err(e)) => return unknown_failure(&e),
        };
        let (Some(install), Some(rom)) = (install, rom) else {
            return json!({"success": true, "pc": false});
        };
        if !is_pc_native(&install.system) {
            return json!({"success": true, "pc": false});
        }
        let key = layout_key(&rom.name);
        let layout = match self.c.layouts.install(&key) {
            Ok(Some(url)) => json!({"key": key, "config_url": url}),
            Ok(None) => Value::Null,
            Err(e) => {
                tracing::warn!("Could not write the controller layout for {:?}: {e}", rom.name);
                Value::Null
            }
        };
        let collection = match self.c.kv.get(COLLECTION_KEY).await {
            Ok(name) => name.filter(|n| !n.is_empty()).unwrap_or_else(|| DEFAULT_COLLECTION.to_string()),
            Err(e) => {
                tracing::warn!("Could not read the PC collection name: {e:#}");
                DEFAULT_COLLECTION.to_string()
            }
        };
        json!({"success": true, "pc": true, "app_id": rom.shortcut_app_id, "collection": collection, "layout": layout})
    }
}
