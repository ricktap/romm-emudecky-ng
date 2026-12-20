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
4. **Everything else follows the brief** and is delivered in separate steps: queue path and extraction, launcher
   detection, shortcut and controller layout, uninstall/update, then save sync (Ren'Py first) with its own ADR.

## Consequences

- The install root is not under EmuDeck's `Emulation/`, so EmuDeck health does not gate PC installs; the drive check does.
- Moving the chosen drive later does not move existing games (same stance as `emudeck_location`).
