//! Finding the program of an unpacked PC game, naming its folder, and composing its launch command (ADR-0024).
//!
//! Pure: callers pass the files found in the game folder (path relative to it, size, exec bit) and get back which
//! one to start. The decision is made from content, never from the archive or platform name: many `*-pc.zip` Ren'Py
//! archives hold both a Linux `.sh` and a Windows `.exe`.

use crate::domain::launch::quote_launch_arg;

/// One file of an unpacked game, `rel` is `/`-separated and relative to the game folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcFile {
    pub rel: String,
    pub size: u64,
    pub exec: bool,
}

/// What a launcher is, best first (the order is the pick order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LauncherKind {
    /// A Ren'Py Linux `.sh` next to `lib/` and `game/`.
    RenPy,
    /// A native executable (nw.js `Game`, Unity `Game.x86_64`, ...).
    NativeBinary,
    /// Any other shell script.
    Script,
    /// A Windows `.exe`, started through Proton.
    Windows,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launcher {
    pub rel: String,
    pub kind: LauncherKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Detection {
    pub best: Option<Launcher>,
    /// Other launchers of the same kind as `best` (the user may prefer one of them).
    pub alternatives: Vec<Launcher>,
    /// Files that must get the exec bit (archives sometimes lose it).
    pub make_executable: Vec<String>,
}

/// Directory depth that is searched: the game folder and one folder below it.
const MAX_COMPONENTS: usize = 3;

const IGNORED_EXE: [&str; 12] = [
    "unitycrashhandler",
    "crashpad",
    "crashreport",
    "unins",
    "uninstall",
    "install",
    "setup",
    "vc_redist",
    "vcredist",
    "dxsetup",
    "notification_helper",
    "dotnet",
];
const IGNORED_BINARY: [&str; 8] = ["python", "pythonw", "chrome-sandbox", "crashpad_handler", "nacl", "unitycrashhandler", "xdg-open", "zenity"];

fn components(rel: &str) -> Vec<&str> {
    rel.split('/').filter(|c| !c.is_empty()).collect()
}

fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(s, _)| s)
}

fn extension(name: &str) -> Option<String> {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())
}

fn parent(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(p, _)| p)
}

fn under_lib(rel: &str) -> bool {
    components(rel).iter().rev().skip(1).any(|c| c.eq_ignore_ascii_case("lib"))
}

fn has_dir(files: &[PcFile], parent_dir: &str, name: &str) -> bool {
    let prefix = if parent_dir.is_empty() { format!("{name}/") } else { format!("{parent_dir}/{name}/") };
    files.iter().any(|f| f.rel.starts_with(&prefix))
}

fn normalized(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn classify(files: &[PcFile], f: &PcFile) -> Option<LauncherKind> {
    if components(&f.rel).len() > MAX_COMPONENTS || under_lib(&f.rel) {
        return None;
    }
    let name = file_name(&f.rel);
    let lower = name.to_ascii_lowercase();
    match extension(name).as_deref() {
        Some("sh") => {
            let dir = parent(&f.rel);
            Some(if has_dir(files, dir, "lib") && has_dir(files, dir, "game") {
                LauncherKind::RenPy
            } else {
                LauncherKind::Script
            })
        }
        Some("exe") => {
            let ignored = lower.ends_with("-32.exe") || IGNORED_EXE.iter().any(|p| lower.starts_with(p) || lower.contains(p));
            (!ignored).then_some(LauncherKind::Windows)
        }
        Some("x86_64" | "x86" | "appimage") => Some(LauncherKind::NativeBinary),
        None if f.exec && !IGNORED_BINARY.iter().any(|p| lower.starts_with(p)) && !lower.contains(".so") => {
            Some(LauncherKind::NativeBinary)
        }
        _ => None,
    }
}

/// Pick the launcher. `game_name` breaks ties (a launcher named like the game wins).
pub fn detect(files: &[PcFile], game_name: &str) -> Detection {
    let wanted = normalized(game_name);
    let mut found: Vec<(Launcher, bool, usize)> = files
        .iter()
        .filter_map(|f| {
            let kind = classify(files, f)?;
            let stem_norm = normalized(stem(file_name(&f.rel)));
            let named = !wanted.is_empty() && !stem_norm.is_empty() && (wanted.contains(&stem_norm) || stem_norm.contains(&wanted));
            Some((Launcher { rel: f.rel.clone(), kind }, named, components(&f.rel).len()))
        })
        .collect();
    found.sort_by(|a, b| {
        (a.0.kind, !a.1, a.2, a.0.rel.to_ascii_lowercase()).cmp(&(b.0.kind, !b.1, b.2, b.0.rel.to_ascii_lowercase()))
    });
    let Some(best) = found.first().map(|f| f.0.clone()) else {
        return Detection::default();
    };
    let alternatives: Vec<Launcher> = found.iter().skip(1).filter(|f| f.0.kind == best.kind).map(|f| f.0.clone()).collect();
    let mut make_executable = Vec::new();
    match best.kind {
        LauncherKind::RenPy => {
            make_executable.push(best.rel.clone());
            let lib = match parent(&best.rel) {
                "" => "lib/".to_string(),
                dir => format!("{dir}/lib/"),
            };
            make_executable.extend(files.iter().filter(|f| f.rel.starts_with(&lib)).map(|f| f.rel.clone()));
        }
        LauncherKind::NativeBinary | LauncherKind::Script => make_executable.push(best.rel.clone()),
        LauncherKind::Windows => {}
    }
    Detection { best: Some(best), alternatives, make_executable }
}

/// The folder name of a game: letters and digits of its name (`Project: Possible` -> `ProjectPossible`).
pub fn game_dir_name(name: &str, rom_id: i64) -> String {
    let cleaned: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).take(64).collect();
    if cleaned.is_empty() { format!("Game{rom_id}") } else { cleaned }
}

/// Launch-command prefix for a native launcher: start it from its own folder. The launch path is appended by the
/// caller (`build_launch_options`).
pub fn native_prefix(work_dir: &str) -> String {
    format!("env -C {}", quote_launch_arg(work_dir))
}

/// Launch-command prefix for a Windows game: Proton run with a prefix that lives next to the game (`compat_data`),
/// so recreating the Steam tile never loses the prefix or the saves inside it.
pub fn proton_prefix(work_dir: &str, compat_data: &str, steam_root: &str, proton: &str) -> String {
    format!(
        "env -C {} STEAM_COMPAT_DATA_PATH={} STEAM_COMPAT_CLIENT_INSTALL_PATH={} {} run",
        quote_launch_arg(work_dir),
        quote_launch_arg(compat_data),
        quote_launch_arg(steam_root),
        quote_launch_arg(proton)
    )
}

pub fn is_windows_launcher(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(rel: &str, exec: bool) -> PcFile {
        PcFile { rel: rel.into(), size: 10, exec }
    }

    fn pick(files: &[PcFile], name: &str) -> Option<(String, LauncherKind)> {
        detect(files, name).best.map(|l| (l.rel, l.kind))
    }

    #[test]
    fn renpy_sh_beats_the_exe_in_the_same_archive() {
        let files = [
            f("ProjectPossible-Patch_22b-pc/ProjectPossible.sh", false),
            f("ProjectPossible-Patch_22b-pc/ProjectPossible.exe", false),
            f("ProjectPossible-Patch_22b-pc/lib/py3-linux-x86_64/python", true),
            f("ProjectPossible-Patch_22b-pc/lib/py3-windows-x86_64/pythonw.exe", false),
            f("ProjectPossible-Patch_22b-pc/game/script.rpyc", false),
        ];
        let d = detect(&files, "Project: Possible");
        assert_eq!(d.best.unwrap().kind, LauncherKind::RenPy);
        assert!(d.make_executable.contains(&"ProjectPossible-Patch_22b-pc/ProjectPossible.sh".to_string()));
        assert!(d.make_executable.contains(&"ProjectPossible-Patch_22b-pc/lib/py3-linux-x86_64/python".to_string()));
        assert!(!d.make_executable.iter().any(|p| p.ends_with("pythonw.exe") && !p.contains("/lib/")));
    }

    #[test]
    fn a_launcher_one_level_below_extra_files_is_found() {
        let files = [
            f("Cheat_code_and_info.txt", false),
            f("Innocent_Witches-0-11-7-beta-fix1-pc/Innocent_Witches.sh", false),
            f("Innocent_Witches-0-11-7-beta-fix1-pc/lib/x/py", true),
            f("Innocent_Witches-0-11-7-beta-fix1-pc/game/a.rpa", false),
        ];
        assert_eq!(pick(&files, "Innocent Witches").unwrap().1, LauncherKind::RenPy);
    }

    #[test]
    fn flat_unity_windows_build() {
        let files = [
            f("GGGL.exe", false),
            f("UnityCrashHandler64.exe", false),
            f("UnityPlayer.dll", false),
            f("GGGL_Data/app.info", false),
        ];
        assert_eq!(pick(&files, "Girl Galley Grand Line"), Some(("GGGL.exe".into(), LauncherKind::Windows)));
        assert!(detect(&files, "x").make_executable.is_empty());
    }

    #[test]
    fn nwjs_binary_and_helpers() {
        let files = [f("Game", true), f("nw", true), f("chrome-sandbox", true), f("libffmpeg.so", true), f("package.nw", false)];
        let d = detect(&files, "Star Knightess Aura (Demo)");
        let best = d.best.unwrap();
        assert_eq!(best.kind, LauncherKind::NativeBinary);
        assert_eq!(best.rel, "Game");
        assert_eq!(d.alternatives.iter().map(|l| l.rel.as_str()).collect::<Vec<_>>(), ["nw"]);
    }

    #[test]
    fn tie_breaks_prefer_the_launcher_named_like_the_game() {
        let files = [f("a/Other.exe", false), f("a/KinkyPhone.exe", false)];
        assert_eq!(pick(&files, "Kinky Phone: Swipe to Seduce").unwrap().0, "a/KinkyPhone.exe");
    }

    #[test]
    fn installers_32bit_and_deep_files_are_ignored() {
        let files = [
            f("setup.exe", false),
            f("unins000.exe", false),
            f("Game-32.exe", false),
            f("vc_redist.x64.exe", false),
            f("a/b/c/Deep.exe", false),
            f("lib/helper.exe", false),
        ];
        assert_eq!(detect(&files, "Game"), Detection::default());
    }

    #[test]
    fn linux_script_without_renpy_and_unity_x86_64() {
        assert_eq!(pick(&[f("run.sh", false)], "g").unwrap().1, LauncherKind::Script);
        let files = [f("Game.x86_64", false), f("run.sh", false), f("Game.exe", false)];
        assert_eq!(pick(&files, "Game").unwrap().1, LauncherKind::NativeBinary);
        assert_eq!(detect(&files, "Game").make_executable, ["Game.x86_64"]);
    }

    #[test]
    fn nothing_found() {
        assert_eq!(detect(&[f("readme.txt", false)], "x"), Detection::default());
        assert_eq!(detect(&[], "x"), Detection::default());
    }

    #[test]
    fn dir_names() {
        assert_eq!(game_dir_name("Project: Possible", 1), "ProjectPossible");
        assert_eq!(game_dir_name("Hero's Harem Guild", 1), "HerosHaremGuild");
        assert_eq!(game_dir_name("Ünïcode ✓", 7), "ncode");
        assert_eq!(game_dir_name("!!!", 7), "Game7");
        assert_eq!(game_dir_name(&"a".repeat(100), 1).len(), 64);
    }

    #[test]
    fn prefixes_quote_spaces_and_dollars() {
        assert_eq!(native_prefix("/g/My Game"), "env -C \"/g/My Game\"");
        let p = proton_prefix("/g/a$b", "/g/.prefixes/a", "/h/Steam", "/h/Proton - Experimental/proton");
        assert_eq!(
            p,
            "env -C \"/g/a\\$b\" STEAM_COMPAT_DATA_PATH=\"/g/.prefixes/a\" STEAM_COMPAT_CLIENT_INSTALL_PATH=\"/h/Steam\" \"/h/Proton - Experimental/proton\" run"
        );
        assert!(is_windows_launcher("/x/Game.EXE") && !is_windows_launcher("/x/g.sh"));
    }
}
