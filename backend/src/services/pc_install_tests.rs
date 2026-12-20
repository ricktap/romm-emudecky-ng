use std::sync::{Arc, Mutex};

use crate::services::pc_install::{DRIVE_MISSING, NO_DRIVE_CHOSEN, PcInstallConfig, PcInstallService};
use crate::services::ports::MountTable;
use crate::services::testing::{DownloadEnv, FakeKv};

struct Mounts(Mutex<std::io::Result<String>>);

impl MountTable for Mounts {
    fn read(&self) -> std::io::Result<String> {
        match &*self.0.lock().unwrap() {
            Ok(text) => Ok(text.clone()),
            Err(e) => Err(std::io::Error::new(e.kind(), e.to_string())),
        }
    }
}

struct Setup {
    env: DownloadEnv,
    kv: Arc<FakeKv>,
    mounts: Arc<Mounts>,
    svc: Arc<PcInstallService>,
    card: String,
}

async fn setup() -> Setup {
    let env = DownloadEnv::new().await;
    let root = env.roms().parent().unwrap().parent().unwrap().to_path_buf();
    let home = root.join("home");
    let card = root.join("run/media/deck/CARD");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&card).unwrap();
    let card_str = card.to_string_lossy().into_owned();
    let table = format!("/dev/x {card_str} ext4 rw 0 0\n");
    let mounts = Arc::new(Mounts(Mutex::new(Ok(table))));
    let kv = Arc::new(FakeKv::default());
    let svc = PcInstallService::new(PcInstallConfig {
        mounts: mounts.clone(),
        kv: kv.clone(),
        files: env.files.clone(),
        home: home.to_string_lossy().into_owned(),
        external_roots: vec![format!("{}/run/media/", root.to_string_lossy())],
    });
    Setup { env, kv, mounts, svc, card: card_str }
}

#[tokio::test]
async fn nothing_chosen_refuses_instead_of_guessing() {
    let s = setup().await;
    let err = s.svc.resolve_root().await.unwrap_err();
    assert_eq!(err["reason"], NO_DRIVE_CHOSEN);
    let status = s.svc.status().await;
    assert_eq!(status["selected"], serde_json::Value::Null);
    assert_eq!(status["selected_available"], false);
}

#[tokio::test]
async fn home_is_always_offered_and_can_be_chosen() {
    let s = setup().await;
    let status = s.svc.status().await;
    let drives = status["drives"].as_array().unwrap();
    assert_eq!(drives[0]["kind"], "internal");
    let home = drives[0]["path"].as_str().unwrap().to_string();
    assert_eq!(s.svc.select(&home).await["success"], true);
    assert_eq!(s.svc.resolve_root().await.unwrap(), format!("{home}/Games"));
}

#[tokio::test]
async fn a_mounted_drive_is_listed_chosen_and_resolved() {
    let s = setup().await;
    let status = s.svc.status().await;
    let drives = status["drives"].as_array().unwrap();
    assert_eq!(drives.len(), 2);
    assert_eq!((drives[1]["path"].clone(), drives[1]["kind"].clone()), (s.card.clone().into(), "external".into()));
    assert!(drives[1]["free_bytes"].as_u64().is_some());
    assert_eq!(s.svc.select(&s.card).await["success"], true);
    assert_eq!(s.kv.rows.lock().unwrap().get("pc_install_drive"), Some(&s.card));
    assert_eq!(s.svc.resolve_root().await.unwrap(), format!("{}/Games", s.card));
    assert_eq!(s.svc.status().await["selected_available"], true);
}

#[tokio::test]
async fn ejecting_the_chosen_card_refuses_instead_of_using_internal_storage() {
    let s = setup().await;
    s.svc.select(&s.card).await;
    *s.mounts.0.lock().unwrap() = Ok(String::new());
    assert_eq!(s.svc.resolve_root().await.unwrap_err()["reason"], DRIVE_MISSING);
    assert_eq!(s.svc.status().await["selected_available"], false);
}

#[tokio::test]
async fn an_unlisted_path_is_rejected() {
    let s = setup().await;
    let r = s.svc.select("/etc").await;
    assert_eq!((r["success"].clone(), r["reason"].clone()), (false.into(), "invalid_drive".into()));
}

#[tokio::test]
async fn a_chosen_drive_that_is_gone_is_reported_not_replaced() {
    let s = setup().await;
    s.kv.insert("pc_install_drive", "/run/media/deck/GONE");
    let err = s.svc.resolve_root().await.unwrap_err();
    assert_eq!(err["reason"], DRIVE_MISSING);
    let status = s.svc.status().await;
    assert_eq!(status["selected"], "/run/media/deck/GONE");
    assert_eq!(status["selected_available"], false);
}

#[tokio::test]
async fn an_empty_path_forgets_the_choice_and_an_unreadable_table_still_offers_home() {
    let s = setup().await;
    s.kv.insert("pc_install_drive", "/x");
    assert_eq!(s.svc.select("").await["success"], true);
    assert!(!s.kv.has("pc_install_drive"));
    *s.mounts.0.lock().unwrap() = Err(std::io::Error::other("no /proc"));
    assert_eq!(s.svc.status().await["drives"].as_array().unwrap().len(), 1);
    let _ = &s.env;
}

#[tokio::test]
async fn a_storage_failure_is_a_failure_response() {
    let s = setup().await;
    s.kv.fail();
    let r = s.svc.select("").await;
    assert_eq!(r["success"], false);
    assert_eq!(s.svc.status().await["success"], false);
    assert_eq!(s.svc.resolve_root().await.unwrap_err()["success"], false);
}
