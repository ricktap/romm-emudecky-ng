//! All I/O: SQLite, `settings.json`, the RomM HTTP API, config files.

pub mod archive_extract;
pub mod controller_layouts;
pub mod db;
pub mod pc_save_files;
pub mod persistence;
pub mod routing_saves;
pub mod proc_mounts;
pub mod plugin_metadata;
pub mod repositories;
pub mod romm;
pub mod download_files;
pub mod emudeck;
pub mod sync_runs;
pub mod sync_library;
pub mod steam_assets;
pub mod game_reads;
pub mod steamgrid;

pub mod versions;
pub mod playtime;
pub mod releases;
pub mod switch_save_safety;
pub mod switch_save_files;
pub mod switch_saves;
pub mod eden_config;
