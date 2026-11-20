//! Hôte de sessions (J17, agent A) : lanceur de mise à jour
//! (`proto::RunUpdate` : attente de l'ancien pid, SHA-256, renommage, relance,
//! retour à l'ancien exe).
//!
//! Déroulé (plan J17, « Remplacement et relance ») :
//! 1. [`validate`] (avant de répondre au client) : `exe` sous
//!    `%LOCALAPPDATA%\orchestrator\update\`, empreinte SHA-256 conforme,
//!    `installed` = exe installé connu de l'hôte = image du client,
//!    `old_pid` = pid du client, `restart_id` sans caractère d'option ;
//! 2. [`run`] : attente de la fin de `old_pid` ; relecture de l'exe et
//!    nouveau contrôle de l'empreinte sur les octets copiés ; renommage de
//!    l'exe installé en `orchestrator.exe.old` ; copie ; lancement de
//!    `orchestrator.exe --restored <restart_id>` ; si le nouvel exe ne se
//!    connecte pas dans `NEW_APP_CONNECT_TIMEOUT`, ou s'il sort : arrêt,
//!    `.old` remis en place, ancien exe relancé (mêmes arguments).
//!
//! `.old` est laissé en place après un remplacement réussi : la nouvelle app
//! le supprime au démarrage suivant réussi.
#![cfg(windows)]

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::proto::RunUpdate;
use super::security::{is_under, same_path};

/// Attente maximale de la fin de l'ancienne app.
pub const OLD_APP_EXIT_TIMEOUT: Duration = Duration::from_secs(60);

/// Où le lanceur a le droit d'agir.
#[derive(Debug, Clone)]
pub struct UpdatePaths {
    /// Dossier des exe compilés (`%LOCALAPPDATA%\orchestrator\update`).
    pub update_root: PathBuf,
    /// Exe installé (`%LOCALAPPDATA%\Orchestrator\orchestrator.exe`).
    pub installed: PathBuf,
}

impl UpdatePaths {
    /// Chemins de production ; `None` sans `LOCALAPPDATA`.
    pub fn for_user() -> Option<Self> {
        Some(UpdatePaths {
            update_root: crate::selfupdate::data_dir()?.join("update"),
            installed: super::security::installed_exe()?,
        })
    }
}

/// Délais du lanceur (tests : raccourcis).
#[derive(Debug, Clone, Copy)]
pub struct RunnerTimeouts {
    pub old_app_exit: Duration,
    pub new_app_connect: Duration,
}

impl Default for RunnerTimeouts {
    fn default() -> Self {
        RunnerTimeouts {
            old_app_exit: OLD_APP_EXIT_TIMEOUT,
            new_app_connect: super::proto::NEW_APP_CONNECT_TIMEOUT,
        }
    }
}

/// Demande validée.
#[derive(Debug, Clone)]
pub struct ValidUpdate {
    pub exe: PathBuf,
    pub sha256: String,
    pub installed: PathBuf,
    pub restart_id: String,
    pub old_pid: u32,
}

/// Issue d'une mise à jour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nouvel exe en place, connecté (pid).
    Replaced { pid: u32 },
    /// Retour à l'ancien exe ; `relaunched` : pid de l'ancien exe relancé.
    RolledBack {
        reason: String,
        relaunched: Option<u32>,
    },
}

/// Empreinte SHA-256 (hexadécimal minuscule).
pub fn sha256_hex(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Empreinte SHA-256 d'un fichier.
pub fn sha256_file(p: &Path) -> io::Result<String> {
    Ok(sha256_hex(&std::fs::read(p)?))
}

fn valid_restart_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Valide une demande `RunUpdate` du client `client_pid` (image
/// `client_image`). Lit l'exe pour vérifier son empreinte.
pub fn validate(
    req: &RunUpdate,
    paths: &UpdatePaths,
    client_pid: u32,
    client_image: &Path,
) -> Result<ValidUpdate, String> {
    let exe = PathBuf::from(&req.exe);
    if !exe.is_absolute() || !is_under(&exe, &paths.update_root) {
        return Err(format!(
            "exe hors de {} : {}",
            paths.update_root.display(),
            exe.display()
        ));
    }
    let installed = PathBuf::from(&req.installed);
    if !same_path(&installed, &paths.installed) {
        return Err(format!("exe installé inconnu : {}", installed.display()));
    }
    if !same_path(client_image, &paths.installed) {
        return Err(format!(
            "le client n'est pas l'exe installé : {}",
            client_image.display()
        ));
    }
    if req.old_pid != client_pid {
        return Err(format!(
            "old_pid {} différent du pid du client {client_pid}",
            req.old_pid
        ));
    }
    if !valid_restart_id(&req.restart_id) {
        return Err(format!("restart_id invalide : {:?}", req.restart_id));
    }
    let want = req.sha256.to_ascii_lowercase();
    if want.len() != 64 || !want.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("sha256 invalide".into());
    }
    let got = sha256_file(&exe).map_err(|e| format!("exe illisible ({}) : {e}", exe.display()))?;
    if got != want {
        return Err(format!("empreinte SHA-256 différente : {got}"));
    }
    Ok(ValidUpdate {
        exe,
        sha256: want,
        installed,
        restart_id: req.restart_id.clone(),
        old_pid: req.old_pid,
    })
}

/// `orchestrator.exe` → `orchestrator.exe.old`.
pub fn old_path(installed: &Path) -> PathBuf {
    let mut s = installed.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

/// Attend la fin du processus `pid` ; vrai s'il est fini (ou introuvable).
pub async fn wait_pid_exit(pid: u32, within: Duration) -> bool {
    tokio::task::spawn_blocking(move || wait_pid_exit_blocking(pid, within))
        .await
        .unwrap_or(false)
}

fn wait_pid_exit_blocking(pid: u32, within: Duration) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if h.is_null() {
        // Processus déjà fini (pid inconnu).
        return true;
    }
    let ms = within.as_millis().min(u32::MAX as u128 - 1) as u32;
    let r = unsafe { WaitForSingleObject(h, ms) };
    unsafe { CloseHandle(h) };
    r == WAIT_OBJECT_0
}

/// Lance l'app `exe --restored <restart_id>`, détachée de l'hôte (hors de
/// son Job s'il y en a un, repli sans ce drapeau).
fn launch(exe: &Path, restart_id: &str) -> io::Result<tokio::process::Child> {
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
    };
    let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    let cmd = |flags: u32| {
        let mut c = tokio::process::Command::new(exe);
        c.arg(super::RESTORED_ARG)
            .arg(restart_id)
            .creation_flags(flags)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Some(dir) = exe.parent() {
            c.current_dir(dir);
        }
        c
    };
    match cmd(base | CREATE_BREAKAWAY_FROM_JOB).spawn() {
        Ok(c) => Ok(c),
        Err(_) => cmd(base).spawn(),
    }
}

/// Supprime `p`, quelques essais (exe tout juste fini).
async fn remove_retry(p: &Path) -> io::Result<()> {
    let mut last = None;
    for _ in 0..20 {
        match std::fs::remove_file(p) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(last.expect("au moins un essai"))
}

/// Remet `.old` en place et relance l'ancien exe.
async fn roll_back(v: &ValidUpdate, reason: String) -> Outcome {
    tracing::warn!(reason, "mise à jour : retour à l'ancien exe");
    let old = old_path(&v.installed);
    if let Err(e) = remove_retry(&v.installed).await {
        tracing::error!("nouvel exe non supprimé : {e}");
    }
    if let Err(e) = std::fs::rename(&old, &v.installed) {
        tracing::error!("ancien exe non remis en place : {e}");
        return Outcome::RolledBack {
            reason: format!("{reason} ; ancien exe non remis en place : {e}"),
            relaunched: None,
        };
    }
    let relaunched = match launch(&v.installed, &v.restart_id) {
        Ok(c) => c.id(),
        Err(e) => {
            tracing::error!("ancien exe non relancé : {e}");
            None
        }
    };
    Outcome::RolledBack { reason, relaunched }
}

/// Exécute une mise à jour validée. `client_pid` : pid du client
/// « interface » courant (`Registry::client_pid`). `Err` : rien n'a été
/// touché (ancienne app pas finie, exe changé entre-temps, renommage
/// refusé).
pub async fn run(
    v: ValidUpdate,
    mut client_pid: watch::Receiver<Option<u32>>,
    t: RunnerTimeouts,
) -> Result<Outcome, String> {
    tracing::info!(exe = %v.exe.display(), old_pid = v.old_pid, "mise à jour : attente de la fin de l'ancienne app");
    if !wait_pid_exit(v.old_pid, t.old_app_exit).await {
        return Err(format!(
            "l'ancienne app (pid {}) ne s'est pas fermée en {} s",
            v.old_pid,
            t.old_app_exit.as_secs()
        ));
    }
    let bytes = std::fs::read(&v.exe).map_err(|e| format!("exe illisible : {e}"))?;
    let got = sha256_hex(&bytes);
    if got != v.sha256 {
        return Err(format!("empreinte SHA-256 différente : {got}"));
    }
    let old = old_path(&v.installed);
    remove_retry(&old)
        .await
        .map_err(|e| format!("ancien {} non supprimé : {e}", old.display()))?;
    std::fs::rename(&v.installed, &old).map_err(|e| format!("renommage refusé : {e}"))?;
    if let Err(e) = std::fs::write(&v.installed, &bytes) {
        let _ = std::fs::remove_file(&v.installed);
        let back = std::fs::rename(&old, &v.installed);
        return Err(format!("copie refusée : {e} (retour : {back:?})"));
    }
    let mut child = match launch(&v.installed, &v.restart_id) {
        Ok(c) => c,
        Err(e) => return Ok(roll_back(&v, format!("nouvel exe non lancé : {e}")).await),
    };
    let Some(pid) = child.id() else {
        return Ok(roll_back(&v, "nouvel exe sorti aussitôt".into()).await);
    };
    tracing::info!(
        pid,
        "mise à jour : nouvel exe lancé, attente de sa connexion"
    );
    // Connexion du nouvel exe (pid), sortie, ou délai.
    let connected = async {
        loop {
            if *client_pid.borrow_and_update() == Some(pid) {
                return true;
            }
            if client_pid.changed().await.is_err() {
                return false;
            }
        }
    };
    let reason = tokio::select! {
        ok = connected => if ok { None } else { Some("hôte arrêté".to_string()) },
        st = child.wait() => Some(format!("nouvel exe sorti ({st:?}) sans se connecter")),
        _ = tokio::time::sleep(t.new_app_connect) => Some(format!(
            "nouvel exe pas connecté en {} s", t.new_app_connect.as_secs()
        )),
    };
    match reason {
        None => {
            tracing::info!(pid, "mise à jour : nouvel exe connecté");
            Ok(Outcome::Replaced { pid })
        }
        Some(reason) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            Ok(roll_back(&v, reason).await)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(exe: &Path, installed: &Path, sha: &str, pid: u32) -> RunUpdate {
        RunUpdate {
            exe: exe.display().to_string(),
            sha256: sha.into(),
            installed: installed.display().to_string(),
            restart_id: "r-1".into(),
            old_pid: pid,
        }
    }

    #[test]
    fn validate_checks_paths_pid_id_and_sha() {
        let dir = std::env::temp_dir().join(format!("orch-runner-{}", uuid::Uuid::new_v4()));
        let up = dir.join("update").join("abc");
        std::fs::create_dir_all(&up).unwrap();
        let exe = up.join("orchestrator.exe");
        std::fs::write(&exe, b"nouveau").unwrap();
        let installed = dir.join("app").join("orchestrator.exe");
        let paths = UpdatePaths {
            update_root: dir.join("update"),
            installed: installed.clone(),
        };
        let sha = sha256_hex(b"nouveau");
        assert!(validate(&req(&exe, &installed, &sha, 7), &paths, 7, &installed).is_ok());
        // Empreinte fausse.
        let e = validate(
            &req(&exe, &installed, &"0".repeat(64), 7),
            &paths,
            7,
            &installed,
        );
        assert!(e.unwrap_err().contains("SHA-256"));
        // Exe hors de update\.
        let out = dir.join("orchestrator.exe");
        std::fs::write(&out, b"nouveau").unwrap();
        assert!(validate(&req(&out, &installed, &sha, 7), &paths, 7, &installed).is_err());
        let dotdot = up.join("..").join("..").join("orchestrator.exe");
        assert!(validate(&req(&dotdot, &installed, &sha, 7), &paths, 7, &installed).is_err());
        // Autre exe installé, autre client, autre pid.
        assert!(validate(&req(&exe, &out, &sha, 7), &paths, 7, &out).is_err());
        assert!(validate(&req(&exe, &installed, &sha, 7), &paths, 7, &out).is_err());
        assert!(validate(&req(&exe, &installed, &sha, 8), &paths, 7, &installed).is_err());
        // restart_id qui ressemble à une option.
        let mut r = req(&exe, &installed, &sha, 7);
        r.restart_id = "--host".into();
        assert!(validate(&r, &paths, 7, &installed).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_path_appends_suffix() {
        assert_eq!(
            old_path(Path::new(r"C:\a\orchestrator.exe")),
            PathBuf::from(r"C:\a\orchestrator.exe.old")
        );
    }
}
