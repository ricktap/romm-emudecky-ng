# PC games install as folders the game launches from, on a drive the user picks

## Status

Accepted (2026-12-21, Patrick). Source: `RomM_NG_PC_Games_Claude_Code_Brief.md` (2026-12-20/21). The roadmap's
"Switch only until 0.80" rule does not apply to this feature (decided by Patrick).

## Context

RomM's Windows / Linux / PC platforms hold Ren'Py, Unity and nw.js games as single archives (`.zip`, `.tar.bz2`,
`.tar.zst`, `.7z`). Today `pc` maps to `dos` (DOSBox), which is wrong for them. They need to be downloaded through the
existing durable queue, unpacked into a folder and started from a Steam shortcut, without an emulator.

## Decision

1. **System name `pc-native`.** `platform_map` sends `win`, `windows`, `linux` and `pc` to it. `dos` keeps DOSBox.
2. **The launcher model does not change** (ADR-0009). Every shortcut's exe stays `bin/rom-launcher-ng`; `launch_options`
   carries the command. A native game bakes `"<GameDir>/<launcher>.sh"`, a Windows game bakes the Proton invocation plus
   the `.exe`. Ownership detection, adoption, removal and sibling groups therefore keep working unchanged. The brief's
   idea of pointing the shortcut's exe at the game is not used.
3. **The install drive is a user choice.** Games go to `<drive>/Games/<GameDir>`, where `<drive>` is one of the drives
   mounted right now (home, plus real filesystems under `/run/media`, `/media`, `/mnt`, `/var/mnt`). The choice is stored
   as a mount point in `kv_config` (`pc_install_drive`) and set through `get_pc_install_drives` /
   `set_pc_install_drive`. No choice, or a chosen drive that is not mounted, **refuses the install** with
   `no_install_drive` / `install_drive_missing`. There is no fallback to another drive, so an ejected SD card never turns
   into files on internal storage. This replaces the brief's "always the SD card": on a Steam Deck the user picks the card,
   on a PC any drive works.
4. **Windows games start through `proton run`, not through a Steam compatibility tool.** The shortcut's exe stays
   `rom-launcher-ng`, so Steam's `SpecifyCompatTool` would run the wrapper script under Wine. `launch_options` is
   `env -C "<dir>" STEAM_COMPAT_DATA_PATH=<prefix> STEAM_COMPAT_CLIENT_INSTALL_PATH=<steam> <proton> run "<exe>"`. The
   prefix lives at `<drive>/Games/.prefixes/<GameDir>`, so recreating the tile (a new appId) never loses it or the saves
   inside it. Proton is "Proton - Experimental" under Steam's `steamapps/common`, else the newest build in
   `compatibilitytools.d`; with none installed the game installs but has empty `launch_options` (`launcher_missing`).
   **Not yet verified on a device**: whether `proton run` outside Steam's container starts every game.
5. **Archives go through the queue as multi-file jobs** (`is_multi`, ETag/`If-Range` resume, space for two copies),
   are unpacked by pure-Rust readers (zip, 7z, tar, gz, bz2, xz, zst; the format is read from the first bytes), and
   moved into place with one rename. `bsdtar` is used only when the zip reader rejects an archive (the Zip64 case in
   the brief); its result is checked for escaping links. Nothing half-unpacked is ever left at `<GameDir>`; a folder
   without this ROM's marker file is never replaced.
6. **Launcher detection** (`domain/pc_launcher.rs`): Ren'Py `.sh` (next to `lib/` and `game/`), then a native binary,
   then another script, then a Windows `.exe`; installers, `*-32.exe` and crash handlers are ignored. Ties go to the
   file named like the game. The other candidates of the same kind show up in the existing launch-file picker (the
   recorded one stays the default, so a re-bake never switches program).
7. **After install** (`finish_pc_install`): the tile goes into the `itch` collection (kv `pc_collection_name` changes
   it) and gets the mouse-pad layout, copied from the user's existing `paprika trainer` layout (or a shipped
   `defaults/controller_neptune_pc.vdf`) with the key `name.lower()` minus colons. Uninstall removes game folder,
   prefix and layout; it only ever deletes a direct child of a `Games` folder.
8. **Save sync reuses the Switch engine** (`compute_sync_action`, `overwrite=false`, conflicts, slots, backups). The save
   subject is a *save root* stored in `kv_config` (`pc_save_root:<rom_id>`): `renpy:<folder>` (`~/.renpy/<folder>`, found
   from `config.save_directory` in the game's `.rpy`, `.rpyc` or `.rpa`, else the single folder a session wrote, else the
   user's pick), `proton:<path below steamuser>` (same proposal rule, chosen from `AppData/*`, `Documents/*`,
   `Saved Games/*`) or `none` (registry-only, shown as "Saves not syncable"). Archive entries are `renpy/<folder>/...`
   and `proton/<path>/...`; the existing "Choose save folder" dialog is reused unchanged. `persistent` is synced; `*.tmp`,
   `*.new` and backups are not.

## Open points (need a device)

- `proton run` without the Steam runtime container, per game.
- Whether Ren'Py rewrites `persistent` on every launch (two devices would then conflict every session). The engine
  treats a change on one side only as an ordinary upload; if this turns out to matter, `persistent` needs its own rule.
- Range/`206` and a strong ETag from RomM for the single-file PC archives (otherwise a dropped connection restarts).

## Consequences

- The install root is not under EmuDeck's `Emulation/`, so EmuDeck health does not gate PC installs; the drive check does.
- Moving the chosen drive later does not move existing games (same stance as `emudeck_location`).
