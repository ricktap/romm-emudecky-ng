//! Orchestration over the ports in [`ports`]; services never name an adapter.

pub mod adoption;
pub mod connection;
pub mod downloads;
pub mod emudeck_location;
pub mod pc_finish;
pub mod pc_install;
#[cfg(test)]
mod emudeck_location_tests;
#[cfg(test)]
mod pc_install_tests;
#[cfg(test)]
mod downloads_pc_tests;
pub mod firmware;
pub mod saves;
pub mod launch;
pub mod launch_choices;
pub mod library;
pub mod library_state;
pub mod ports;
pub mod rom_removal;
pub mod settings;

#[cfg(test)]
pub mod testing;
pub mod library_fetcher;
pub mod sync_reporter;
pub mod sync_orchestrator;
pub mod artwork;
pub mod shortcut_removal;
pub mod game_detail;
pub mod game_covers;
pub mod steamgrid;
pub mod external_content;
pub mod emulator_starter;

#[cfg(test)]
mod game_artwork_tests;

pub mod versions;
pub mod playtime;
pub mod update;
pub mod launch_gate;
pub mod game_actions;

#[cfg(test)]
mod lifecycle_tests;
