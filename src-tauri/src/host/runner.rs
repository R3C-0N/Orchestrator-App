//! Hôte de sessions (J17, agent A) : lanceur de mise à jour
//! (`proto::RunUpdate` : attente de l'ancien pid, SHA-256, remplacement,
//! relance, retour à l'ancien exe).
//!
//! Déroulé (plan J17, « Remplacement et relance ») :
//! 1. [`validate`] (avant de répondre au client) : `exe` sous
//!    `%LOCALAPPDATA%\orchestrator\update\`, empreinte SHA-256 conforme (sans
//!    casse), `installed` = exe installé connu de l'hôte = image du client,
//!    `old_pid` = pid du client (vérifié par `verify_client`), `restart_id`
//!    sans caractère d'option ; un handle `SYNCHRONIZE` sur `old_pid` est
//!    ouvert dès ce moment et gardé jusqu'à [`run`] (pas de réutilisation du
//!    pid entre-temps) ; `OpenProcess` en échec pour une autre raison que
//!    « processus inexistant » : refus ;
//! 2. [`run`] : attente de la fin de l'ancienne app (par ce handle) ;
//!    relecture de l'exe, nouveau contrôle de l'empreinte sur les octets
//!    copiés, écriture dans `orchestrator.exe.new` (lecture et écriture dans
//!    `spawn_blocking`) ; copie de l'exe installé en `orchestrator.exe.old` ;
//!    renommage de `.new` par-dessus l'exe installé (l'exe installé n'est
//!    donc jamais absent) ; si ce renommage est refusé (exe encore ouvert
//!    par un autre processus), repli : exe installé renommé en `.old`, puis
//!    `.new` renommé à sa place. Lancement de `orchestrator.exe --restored
//!    <restart_id>` ; si le nouvel exe ne se connecte pas dans
//!    `NEW_APP_CONNECT_TIMEOUT`, ou s'il sort : arrêt, `.old` remis en place,
//!    ancien exe relancé (mêmes arguments).
//!
//! Reprise ([`recover`], appelée par l'**hôte à son démarrage**, après la
//! création du pipe, donc par un seul hôte à la fois) : hôte tué au milieu
//! du repli (exe installé absent, `.old` présent) → `.old` remis en place ;
//! `.new` restant → supprimé. L'app ne peut pas le faire elle-même : dans ce
//! cas son exe n'existe plus.
//!
//! `.old` est laissé en place après un remplacement réussi : la nouvelle app
//! le supprime au démarrage suivant réussi.
#![cfg(windows)]

use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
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
#[derive(Debug)]
pub struct ValidUpdate {
    pub exe: PathBuf,
    pub sha256: String,
    pub installed: PathBuf,
    pub restart_id: String,
    pub old_pid: u32,
    /// Handle `SYNCHRONIZE` sur l'ancienne app, ouvert à la validation ;
    /// `None` : déjà finie.
    old_process: Option<OwnedHandle>,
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

/// Handle `SYNCHRONIZE` sur `pid` ; `None` si le processus n'existe pas
/// (ou plus) ; `Err` pour toute autre raison (droits…).
fn open_for_wait(pid: u32) -> Result<Option<OwnedHandle>, String> {
    use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
    let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if h.is_null() {
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(None);
        }
        return Err(format!("ancienne app (pid {pid}) inaccessible : {e}"));
    }
    // Sûreté : handle valide, possédé ici seulement.
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(h as _) }))
}

/// Valide une demande `RunUpdate` du client `client_pid` (image
/// `client_image`, vérifiés par `verify_client`). Lit l'exe pour vérifier
/// son empreinte, puis ouvre le handle d'attente sur `old_pid`.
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
    let old_process = open_for_wait(req.old_pid)?;
    Ok(ValidUpdate {
        exe,
        sha256: want,
        installed,
        restart_id: req.restart_id.clone(),
        old_pid: req.old_pid,
        old_process,
    })
}

fn with_suffix(installed: &Path, suffix: &str) -> PathBuf {
    let mut s = installed.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// `orchestrator.exe` → `orchestrator.exe.old`.
pub fn old_path(installed: &Path) -> PathBuf {
    with_suffix(installed, ".old")
}

/// `orchestrator.exe` → `orchestrator.exe.new`.
pub fn new_path(installed: &Path) -> PathBuf {
    with_suffix(installed, ".new")
}

/// Reprise au démarrage de l'hôte : exe installé absent et `.old` présent
/// (hôte tué pendant le repli du remplacement) → `.old` remis en place ;
/// `.new` restant supprimé. Renvoie vrai si `.old` a été remis.
pub fn recover(paths: &UpdatePaths) -> io::Result<bool> {
    let installed = &paths.installed;
    let old = old_path(installed);
    let mut restored = false;
    if !installed.exists() && old.exists() {
        std::fs::rename(&old, installed)?;
        tracing::warn!(exe = %installed.display(), "mise à jour interrompue : ancien exe remis en place");
        restored = true;
    }
    let new = new_path(installed);
    if new.exists() {
        std::fs::remove_file(&new)?;
    }
    Ok(restored)
}

fn wait_handle_blocking(h: &OwnedHandle, within: Duration) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let ms = within.as_millis().min(u32::MAX as u128 - 1) as u32;
    unsafe { WaitForSingleObject(h.as_raw_handle() as _, ms) == WAIT_OBJECT_0 }
}

/// Attend la fin du processus `pid` ; vrai s'il est fini (ou introuvable).
pub async fn wait_pid_exit(pid: u32, within: Duration) -> bool {
    tokio::task::spawn_blocking(move || match open_for_wait(pid) {
        Ok(None) => true,
        Ok(Some(h)) => wait_handle_blocking(&h, within),
        Err(_) => false,
    })
    .await
    .unwrap_or(false)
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

/// Renomme `from` en `to` (remplacé s'il existe), quelques essais (exe
/// tout juste fini).
async fn rename_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut last = None;
    for _ in 0..30 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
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
    if let Err(e) = rename_retry(&old, &v.installed).await {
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

/// Relit l'exe, vérifie l'empreinte, écrit `.new`, sauvegarde l'exe
/// installé en `.old` et met `.new` à sa place (bloquant).
fn install_blocking(exe: &Path, sha256: &str, installed: &Path) -> Result<(), String> {
    let bytes = std::fs::read(exe).map_err(|e| format!("exe illisible : {e}"))?;
    let got = sha256_hex(&bytes);
    if got != sha256 {
        return Err(format!("empreinte SHA-256 différente : {got}"));
    }
    let new = new_path(installed);
    let old = old_path(installed);
    let cleanup = || {
        let _ = std::fs::remove_file(&new);
    };
    std::fs::write(&new, &bytes).map_err(|e| {
        cleanup();
        format!("copie refusée : {e}")
    })?;
    // Sauvegarde : l'exe installé reste en place pendant la copie.
    if let Err(e) = std::fs::copy(installed, &old) {
        cleanup();
        return Err(format!("sauvegarde en .old refusée : {e}"));
    }
    if std::fs::rename(&new, installed).is_ok() {
        return Ok(());
    }
    // Repli : exe installé encore ouvert (renommage par-dessus refusé), mais
    // un exe en cours d'exécution peut être renommé.
    if let Err(e) = std::fs::rename(installed, &old) {
        cleanup();
        return Err(format!("renommage en .old refusé : {e}"));
    }
    if let Err(e) = std::fs::rename(&new, installed) {
        let back = std::fs::rename(&old, installed);
        cleanup();
        return Err(format!("mise en place refusée : {e} (retour : {back:?})"));
    }
    Ok(())
}

/// Exécute une mise à jour validée. `client_pid` : pid du client
/// « interface » courant (`Registry::client_pid`). `Err` : l'exe installé
/// n'a pas été changé (ancienne app pas finie, exe changé entre-temps,
/// copie ou renommage refusés).
pub async fn run(
    v: ValidUpdate,
    client_pid: watch::Receiver<Option<u32>>,
    t: RunnerTimeouts,
) -> Result<Outcome, String> {
    run_with(v, client_pid, t, |_| {}).await
}

/// Comme [`run`] ; `on_launch` reçoit le pid du nouvel exe dès son
/// lancement (tests).
pub async fn run_with(
    mut v: ValidUpdate,
    mut client_pid: watch::Receiver<Option<u32>>,
    t: RunnerTimeouts,
    on_launch: impl FnOnce(u32) + Send,
) -> Result<Outcome, String> {
    tracing::info!(exe = %v.exe.display(), old_pid = v.old_pid, "mise à jour : attente de la fin de l'ancienne app");
    if let Some(h) = v.old_process.take() {
        let within = t.old_app_exit;
        let done = tokio::task::spawn_blocking(move || wait_handle_blocking(&h, within))
            .await
            .unwrap_or(false);
        if !done {
            return Err(format!(
                "l'ancienne app (pid {}) ne s'est pas fermée en {} s",
                v.old_pid,
                t.old_app_exit.as_secs()
            ));
        }
    }
    let (exe, sha, installed) = (v.exe.clone(), v.sha256.clone(), v.installed.clone());
    tokio::task::spawn_blocking(move || install_blocking(&exe, &sha, &installed))
        .await
        .map_err(|e| format!("copie interrompue : {e}"))??;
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
    on_launch(pid);
    // Connexion du nouvel exe (pid), sortie, ou délai ; la connexion
    // l'emporte si les deux sont prêtes.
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
        biased;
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
        let me = std::process::id();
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
        let v = validate(&req(&exe, &installed, &sha, me), &paths, me, &installed).unwrap();
        assert!(v.old_process.is_some(), "handle ouvert dès la validation");
        // Empreinte en majuscules : acceptée.
        let up_sha = sha.to_ascii_uppercase();
        assert!(validate(&req(&exe, &installed, &up_sha, me), &paths, me, &installed).is_ok());
        // Empreinte fausse.
        let e = validate(
            &req(&exe, &installed, &"0".repeat(64), me),
            &paths,
            me,
            &installed,
        );
        assert!(e.unwrap_err().contains("SHA-256"));
        // Exe hors de update\.
        let out = dir.join("orchestrator.exe");
        std::fs::write(&out, b"nouveau").unwrap();
        assert!(validate(&req(&out, &installed, &sha, me), &paths, me, &installed).is_err());
        let dotdot = up.join("..").join("..").join("orchestrator.exe");
        assert!(validate(&req(&dotdot, &installed, &sha, me), &paths, me, &installed).is_err());
        // Autre exe installé, autre client, autre pid.
        assert!(validate(&req(&exe, &out, &sha, me), &paths, me, &out).is_err());
        assert!(validate(&req(&exe, &installed, &sha, me), &paths, me, &out).is_err());
        assert!(validate(&req(&exe, &installed, &sha, me + 1), &paths, me, &installed).is_err());
        // restart_id qui ressemble à une option.
        let mut r = req(&exe, &installed, &sha, me);
        r.restart_id = "--host".into();
        assert!(validate(&r, &paths, me, &installed).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `OpenProcess` refusé pour une autre raison que « inexistant » (le
    /// processus System, pid 4) : refus ; pid inexistant : `None`.
    #[test]
    fn open_for_wait_distinguishes_gone_from_denied() {
        assert!(open_for_wait(4).is_err());
        // Les pid sont multiples de 4 : 0xFFFF_FFF1 n'existe jamais.
        assert!(open_for_wait(0xFFFF_FFF1).unwrap().is_none());
    }

    #[test]
    fn suffixes() {
        assert_eq!(
            old_path(Path::new(r"C:\a\orchestrator.exe")),
            PathBuf::from(r"C:\a\orchestrator.exe.old")
        );
        assert_eq!(
            new_path(Path::new(r"C:\a\orchestrator.exe")),
            PathBuf::from(r"C:\a\orchestrator.exe.new")
        );
    }

    #[test]
    fn recover_restores_old_and_removes_new() {
        let dir = std::env::temp_dir().join(format!("orch-recover-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let installed = dir.join("orchestrator.exe");
        let paths = UpdatePaths {
            update_root: dir.join("update"),
            installed: installed.clone(),
        };
        // Hôte tué entre le renommage en .old et la mise en place.
        std::fs::write(old_path(&installed), b"ancien").unwrap();
        std::fs::write(new_path(&installed), b"nouveau").unwrap();
        assert!(recover(&paths).unwrap());
        assert_eq!(std::fs::read(&installed).unwrap(), b"ancien");
        assert!(!old_path(&installed).exists());
        assert!(!new_path(&installed).exists());
        // État normal après un remplacement réussi : rien à faire, .old gardé.
        std::fs::write(old_path(&installed), b"ancien").unwrap();
        assert!(!recover(&paths).unwrap());
        assert!(old_path(&installed).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
