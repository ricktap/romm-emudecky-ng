# PC games (Windows and Linux builds from RomM)

1. **Pick a drive.** Systems tab → *PC games* → *Install drive*. Games are installed to a `Games` folder on that drive.
   With no drive chosen, or the chosen one not connected, installs are refused (never moved to another drive).
2. **Install.** Press install on a game of RomM's Windows / Linux platform. It downloads through the normal queue
   (pause, resume, cancel), is unpacked, and gets a Steam tile in the `itch` collection with a mouse-pad controller layout.
3. **Windows games** start through Proton ("Proton - Experimental" if installed). Their Proton prefix lives next to the
   game (`Games/.prefixes/<Game>`).
4. **Saves.** Ren'Py games sync `~/.renpy/<save_directory>` (found automatically). For other games the *Saves* chip says
   *Choose save folder*: play once, then pick the folder that changed. Windows games with registry-only progress can be
   marked *not syncable*.
5. **Updates.** Installing the same game again replaces the folder and keeps `game/saves/`.

Controller layout: copied from an existing layout called `paprika trainer` (or `defaults/controller_neptune_pc.vdf` in
the plugin). Without either, tiles keep Steam's default layout.
