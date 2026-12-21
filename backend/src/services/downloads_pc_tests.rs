//! PC games through the download queue (ADR-0024): archives of any format unpacked into `<drive>/Games/<GameDir>`.

use std::io::Write;
use std::path::Path;

use serde_json::{Value, json};

use crate::services::ports::{DownloadJobRepo, LibraryRepo};
use crate::services::testing::{DownloadEnv, zip_bytes};

const ROM: i64 = 31;

fn pc_rom(id: i64, name: &str, fs_name: &str, size: usize) -> Value {
    json!({
        "id": id, "name": name, "fs_name": fs_name, "fs_name_no_ext": fs_name, "fs_size_bytes": size,
        "platform_slug": "pc-native", "platform_fs_slug": "pc", "platform_name": "Windows",
        "has_multiple_files": false, "has_nested_single_file": false,
        "files": [{"file_name": fs_name, "file_size_bytes": size}],
    })
}

async fn env_with(name: &str, fs_name: &str, archive: Vec<u8>) -> DownloadEnv {
    let env = DownloadEnv::new().await;
    env.choose_pc_drive().await;
    env.seed_rom(ROM, "pc-native", fs_name, Some(777), None).await;
    env.romm.set_rom(pc_rom(ROM, name, fs_name, archive.len()));
    env.romm.set_content(ROM, archive);
    env
}

fn games(env: &DownloadEnv) -> String {
    format!("{}/Games", env.pc_home().display())
}

fn renpy_zip() -> Vec<u8> {
    zip_bytes(&[
        ("ProjectPossible-pc/ProjectPossible.sh", b"#!/bin/sh\n"),
        ("ProjectPossible-pc/ProjectPossible.exe", b"MZ"),
        ("ProjectPossible-pc/lib/py3-linux-x86_64/python", b"elf"),
        ("ProjectPossible-pc/game/script.rpyc", b"rpyc"),
    ])
}

fn exec(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o111 != 0
}

#[tokio::test]
async fn nothing_is_downloaded_until_a_drive_is_chosen() {
    let env = DownloadEnv::new().await;
    env.seed_rom(ROM, "pc-native", "g.zip", None, None).await;
    env.romm.set_rom(pc_rom(ROM, "G", "g.zip", 10));
    let r = env.svc.start_download(ROM).await;
    assert_eq!((r["success"].clone(), r["reason"].clone()), (false.into(), "no_install_drive".into()));
    assert!(env.romm.calls().is_empty() && env.jobs.all().await.unwrap().is_empty());
    assert!(!Path::new(&games(&env)).exists());
}

#[tokio::test]
async fn a_renpy_zip_lands_in_games_with_a_native_launcher_and_ignores_emudeck_health() {
    use crate::domain::emudeck_health::EmuDeckHealth;
    let env = env_with("Project: Possible", "ProjectPossible-pc.zip", renpy_zip()).await;
    *env.health.lock().unwrap() = EmuDeckHealth::Absent;
    assert_eq!(env.svc.start_download(ROM).await["success"], true);
    env.wait_status(ROM, "completed").await;
    let dir = format!("{}/ProjectPossible", games(&env));
    let sh = format!("{dir}/ProjectPossible.sh");
    assert!(exec(&sh) && exec(&format!("{dir}/lib/py3-linux-x86_64/python")), "exec bits restored");
    assert!(Path::new(&format!("{dir}/game/script.rpyc")).is_file());
    let install = env.library.install(ROM).await.unwrap().unwrap();
    assert_eq!((install.file_path.as_str(), install.rom_dir.as_deref(), install.system.as_str()), (sh.as_str(), Some(dir.as_str()), "pc-native"));
    assert_eq!(std::fs::read_to_string(format!("{dir}/.emudecky-rom-id")).unwrap(), ROM.to_string());
    assert!(!Path::new(&format!("{}/.romm-tmp/{ROM}", games(&env))).exists());
    assert!(!Path::new(&format!("{}/.romm-tmp/{ROM}.d", games(&env))).exists());
    assert!(Path::new(&format!("{}/.prefixes/ProjectPossible", games(&env))).is_dir());
    assert!(env.events.statuses(ROM).contains(&"extracting".to_string()));
    let complete = &env.events.named("download_complete")[0];
    assert_eq!(complete["app_id"], 777);
    assert_eq!(complete["launch_options"], format!("env -C \"{dir}\" \"{sh}\""));
    assert!(!env.roms().join("pc-native").exists(), "nothing under EmuDeck's roms folder");
}

fn removal(env: &DownloadEnv) -> crate::services::rom_removal::RomRemovalService {
    crate::services::rom_removal::RomRemovalService::new(crate::services::rom_removal::RomRemovalServiceConfig {
        library: env.library.clone(),
        files: env.files.clone(),
        paths: std::sync::Arc::new(crate::services::testing::FixedPaths { roms: env.roms_s(), bios: String::new() }),
        layouts: env.layouts.clone(),
    })
}

#[tokio::test]
async fn a_flat_windows_zip_is_wrapped_and_started_through_proton() {
    let zip = zip_bytes(&[("GGGL.exe", b"MZ"), ("UnityCrashHandler64.exe", b"MZ"), ("GGGL_Data/app.info", b"x")]);
    let env = env_with("Girl Galley Grand Line", "GGGL_Windows_0-3-2_Public.zip", zip).await;
    *env.locator.proton.lock().unwrap() = Some(("/h/Proton - Experimental/proton".into(), "/h/Steam".into()));
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    let dir = format!("{}/GirlGalleyGrandLine", games(&env));
    assert!(Path::new(&format!("{dir}/GGGL.exe")).is_file() && Path::new(&format!("{dir}/GGGL_Data/app.info")).is_file());
    let launch = env.events.named("download_complete")[0]["launch_options"].as_str().unwrap().to_string();
    assert_eq!(
        launch,
        format!(
            "env -C \"{dir}\" STEAM_COMPAT_DATA_PATH=\"{}/.prefixes/GirlGalleyGrandLine\" STEAM_COMPAT_CLIENT_INSTALL_PATH=\"/h/Steam\" \"/h/Proton - Experimental/proton\" run \"{dir}/GGGL.exe\"",
            games(&env)
        )
    );
}

#[tokio::test]
async fn without_proton_a_windows_game_installs_but_has_no_launch_command() {
    let zip = zip_bytes(&[("Game.exe", b"MZ")]);
    let env = env_with("Slut Maker", "SlutMaker_itch_Windows.zip", zip).await;
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    assert_eq!(env.events.named("download_complete")[0]["launch_options"], "");
    assert!(env.library.install(ROM).await.unwrap().is_some());
}

#[tokio::test]
async fn the_format_comes_from_the_content_not_the_file_name() {
    let mut tar = tar::Builder::new(Vec::new());
    let data = b"#!/bin/sh\n";
    let mut h = tar::Header::new_gnu();
    h.set_size(data.len() as u64);
    h.set_mode(0o755);
    h.set_cksum();
    tar.append_data(&mut h, "Queen_Trainer/QueenTrainer.sh", &data[..]).unwrap();
    for (path, body) in [("Queen_Trainer/lib/x/py", &b"p"[..]), ("Queen_Trainer/game/a.rpyc", &b"r"[..])] {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, path, body).unwrap();
    }
    let mut enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    enc.write_all(&tar.into_inner().unwrap()).unwrap();
    let env = env_with("Queen Trainer", "Queen_Trainer_1.05-linux", enc.finish().unwrap()).await;
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    assert!(exec(&format!("{}/QueenTrainer/QueenTrainer.sh", games(&env))));
}

#[tokio::test]
async fn an_unusable_download_fails_cleanly_and_leaves_no_game_folder() {
    let env = env_with("Broken", "Broken.zip", b"<html>502 Bad Gateway</html>".to_vec()).await;
    env.svc.start_download(ROM).await;
    let entry = env.wait_status(ROM, "failed").await;
    assert!(entry["error"].as_str().is_some_and(|e| !e.is_empty()));
    assert!(!Path::new(&format!("{}/Broken", games(&env))).exists());
    assert!(env.library.install(ROM).await.unwrap().is_none());
}

#[tokio::test]
async fn an_archive_without_anything_to_start_fails_and_is_not_installed() {
    let env = env_with("Empty Game", "empty.zip", zip_bytes(&[("readme.txt", b"hi"), ("data/a.bin", b"1")])).await;
    env.svc.start_download(ROM).await;
    let entry = env.wait_status(ROM, "failed").await;
    assert!(entry["error"].as_str().unwrap().contains("No program to start"));
    assert!(!Path::new(&format!("{}/EmptyGame", games(&env))).exists());
    assert!(!Path::new(&format!("{}/.romm-tmp/{ROM}.d", games(&env))).exists(), "scratch is removed");
}

#[tokio::test]
async fn a_folder_that_is_not_ours_is_never_overwritten() {
    let env = env_with("Project: Possible", "pp.zip", renpy_zip()).await;
    let dir = format!("{}/ProjectPossible", games(&env));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/mine.txt"), b"hand installed").unwrap();
    let r = env.svc.start_download(ROM).await;
    assert_eq!((r["success"].clone(), r["reason"].clone()), (false.into(), "already_exists".into()));
    assert_eq!(std::fs::read(format!("{dir}/mine.txt")).unwrap(), b"hand installed");
    assert!(env.romm.calls().is_empty());
}

#[tokio::test]
async fn reinstalling_replaces_the_game_and_keeps_its_saves() {
    let env = env_with("Project: Possible", "pp.zip", renpy_zip()).await;
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    let dir = format!("{}/ProjectPossible", games(&env));
    std::fs::create_dir_all(format!("{dir}/game/saves")).unwrap();
    std::fs::write(format!("{dir}/game/saves/1-1.save"), b"progress").unwrap();
    std::fs::write(format!("{dir}/old-version-only.txt"), b"x").unwrap();
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    assert_eq!(std::fs::read(format!("{dir}/game/saves/1-1.save")).unwrap(), b"progress");
    assert!(!Path::new(&format!("{dir}/old-version-only.txt")).exists());
    assert!(Path::new(&format!("{dir}/ProjectPossible.sh")).is_file());
    assert!(!Path::new(&format!("{}/.romm-tmp/{ROM}.old", games(&env))).exists());
}

#[tokio::test]
async fn a_crashed_extraction_is_redone_from_scratch() {
    let env = env_with("Project: Possible", "pp.zip", renpy_zip()).await;
    let stale = format!("{}/.romm-tmp/{ROM}.d/junk", games(&env));
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(format!("{stale}/half.bin"), b"half").unwrap();
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    let dir = format!("{}/ProjectPossible", games(&env));
    assert!(!Path::new(&format!("{dir}/junk")).exists());
    assert!(Path::new(&format!("{dir}/ProjectPossible.sh")).is_file());
}

#[tokio::test]
async fn an_unpacked_copy_needs_room_too() {
    let env = env_with("Project: Possible", "pp.zip", renpy_zip()).await;
    let size = renpy_zip().len() as u64;
    *env.files.free.lock().unwrap() = Some(size + 100 * 1024 * 1024); // fits one copy plus the buffer, not two
    let r = env.svc.start_download(ROM).await;
    assert_eq!(r["reason"], "insufficient_space");
    *env.files.free.lock().unwrap() = Some(size * 2 + 100 * 1024 * 1024);
    assert_eq!(env.svc.start_download(ROM).await["success"], true);
}

#[tokio::test]
async fn uninstall_removes_the_game_and_its_prefix_but_never_a_folder_outside_games() {
    let env = env_with("Project: Possible", "pp.zip", renpy_zip()).await;
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    let dir = format!("{}/ProjectPossible", games(&env));
    assert!(Path::new(&format!("{}/.prefixes/ProjectPossible", games(&env))).is_dir());
    let outside = env.dir.path().join("precious");
    std::fs::create_dir_all(&outside).unwrap();
    // A record pointing outside a Games folder is refused.
    let mut hostile = env.library.install(ROM).await.unwrap().unwrap();
    hostile.rom_dir = Some(outside.to_string_lossy().into_owned());
    env.library.save_install(&hostile).await.unwrap();
    removal(&env).remove_rom(ROM).await;
    assert!(outside.is_dir() && Path::new(&dir).is_dir());
    // The honest record removes the game and its prefix.
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    assert_eq!(removal(&env).remove_rom(ROM).await["success"], true);
    assert!(!Path::new(&dir).exists());
    assert!(!Path::new(&format!("{}/.prefixes/ProjectPossible", games(&env))).exists());
    assert!(Path::new(&games(&env)).is_dir(), "Games itself stays");
}

fn finisher(env: &DownloadEnv) -> std::sync::Arc<crate::services::pc_finish::PcFinishService> {
    crate::services::pc_finish::PcFinishService::new(crate::services::pc_finish::PcFinishConfig {
        library: env.library.clone(),
        kv: env.kv.clone(),
        layouts: env.layouts.clone(),
    })
}

#[tokio::test]
async fn a_finished_pc_install_gets_a_layout_a_collection_and_loses_both_on_uninstall() {
    let env = env_with("Project: Possible", "pp.zip", renpy_zip()).await;
    *env.layouts.template.lock().unwrap() = true;
    env.sql("UPDATE roms SET name = 'Project: Possible' WHERE rom_id = 31").await;
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    let done = finisher(&env).finish(ROM).await;
    assert_eq!(done["pc"], true);
    assert_eq!(done["app_id"], 777);
    assert_eq!(done["collection"], "itch");
    assert_eq!(done["layout"]["key"], "project possible");
    assert_eq!(done["layout"]["config_url"], "usercloud://project possible/controller_neptune");
    env.kv.insert("pc_collection_name", "PC");
    assert_eq!(finisher(&env).finish(ROM).await["collection"], "PC");
    removal(&env).remove_rom(ROM).await;
    assert_eq!(*env.layouts.removed.lock().unwrap(), ["project possible"]);
}

#[tokio::test]
async fn finishing_is_a_no_op_for_other_systems_and_tolerates_a_missing_template() {
    let env = DownloadEnv::new().await;
    env.seed_rom(5, "switch", "a.nsp", None, None).await;
    assert_eq!(finisher(&env).finish(5).await["pc"], false);
    assert_eq!(finisher(&env).finish(404).await["pc"], false);
    let env = env_with("Project: Possible", "pp.zip", renpy_zip()).await;
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    let done = finisher(&env).finish(ROM).await;
    assert_eq!((done["pc"].clone(), done["layout"].clone()), (true.into(), Value::Null));
}

#[tokio::test]
async fn several_programs_in_one_game_can_be_chosen_and_the_recorded_one_stays_the_default() {
    let zip = zip_bytes(&[("Game/Alpha.exe", b"MZ"), ("Game/Beta.exe", b"MZ"), ("Game/Beta_Data/x", b"1")]);
    let env = env_with("Beta", "beta.zip", zip).await;
    *env.locator.proton.lock().unwrap() = Some(("/p/proton".into(), "/s".into()));
    env.svc.start_download(ROM).await;
    env.wait_status(ROM, "completed").await;
    let install = env.library.install(ROM).await.unwrap().unwrap();
    assert!(install.file_path.ends_with("/Beta/Beta.exe"), "{}", install.file_path);
    let found = env.launch.enumerate_launch_files(&install).await;
    assert_eq!(found.iter().map(|d| d.filename.as_str()).collect::<Vec<_>>(), ["Beta.exe", "Alpha.exe"]);
    assert_eq!(env.launch.resolve_bake_path(&install, None).await, install.file_path);
    let picked = env.launch.resolve_bake_path(&install, Some("Alpha.exe")).await;
    assert!(picked.ends_with("/Beta/Alpha.exe"));
    let options = env.launch.launch_options_for_install(&install, None, &picked);
    assert!(options.contains("\"/p/proton\" run") && options.ends_with("Alpha.exe\""), "{options}");
}
