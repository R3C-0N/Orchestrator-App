//! Compilation du cœur en arrière-plan (J17, étape C) et préparation du
//! redémarrage.
//!
//! Quand une amélioration fusionnée modifie le cœur Rust (« relance
//! requise », `ImproveOutcome::RestartRequired`), l'exe est compilé **dans
//! l'app**, en tâche de fond :
//!
//! 1. garde de place : au moins [`MIN_FREE_BYTES`] libres sur le disque de
//!    `CARGO_TARGET_DIR` (`%LOCALAPPDATA%\orchestrator\target`, partagé avec
//!    les tests du pipeline), sinon échec avec la raison ;
//! 2. worktree **détaché** `work\build-<court>` du clone sur le commit
//!    fusionné (jamais l'arbre du clone, où les cycles suivants fusionnent),
//!    `node_modules` relié à celui du clone si `package-lock.json` est
//!    identique (comme le pipeline), sinon `npm ci` ;
//! 3. `npm run tauri build -- --no-bundle` ([`TauriBuilder`] ; pas
//!    `cargo build --release` seul : sans `custom-protocol`, l'exe
//!    chercherait `devUrl`), toolchain résolue du pipeline (`tools`) ;
//! 4. exe copié dans `update\<commit>\orchestrator.exe`, SHA-256 calculé,
//!    identité lue par `--version-json` sur la copie ;
//! 5. worktree supprimé (succès ou échec), anciennes versions de `update\`
//!    supprimées.
//!
//! L'état est persistant (`update\state.json`) : une compilation inachevée
//! (app fermée pendant la compilation) est reprise au démarrage
//! ([`CoreUpdater::resume`]) ; un exe prêt le reste après une relance.
//!
//! Redémarrage ([`CoreUpdater::restart_now`]) : **rattachement** si l'exe
//! compilé a la même empreinte d'hôte (`host_fp`) et le même protocole que
//! l'hôte en cours (les sessions continuent : `HoldForRestart` puis
//! `RunUpdate`) ; sinon **repli** : attente du repos de toutes les sessions
//! (`WaitingIdle`), « Redémarrer quand même » permis après [`FORCE_AFTER`],
//! puis `RunUpdate` (reprise des onglets par `--resume`). Refusé pendant un
//! cycle `/ameliorer` non terminé. L'hôte est vu par le trait
//! [`RestartHost`] (client de l'hôte branché à l'étape F).
//!
//! État des onglets ([`write_restart`], [`take_restart`]) :
//! `%LOCALAPPDATA%\orchestrator\restart.json`, au plus [`RESTART_MAX_BYTES`],
//! ignoré au-delà de [`RESTART_MAX_AGE`], effacé à la lecture.
//!
//! Ce module ne connaît pas Tauri : `api::self_update` le branche sur l'app.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::git::{self, git};
use super::BoxFut;
use crate::api::types::{CoreError, CoreUpdateStatus, RestartState};
use crate::build_info::VersionInfo;
use crate::host::proto::{RunUpdate, RESTART_HOLD_MAX};

/// Place libre minimale sur le disque de `CARGO_TARGET_DIR` avant de
/// compiler (10 Go : une compilation de release ajoute ≈ 2 Go au `target`
/// partagé, plus les fichiers intermédiaires).
pub const MIN_FREE_BYTES: u64 = 10 * 1024 * 1024 * 1024;

/// Dossier des exe compilés, sous le dossier de données.
pub const UPDATE_DIR: &str = "update";

/// État persistant de la compilation, dans [`UPDATE_DIR`].
pub const STATE_FILE: &str = "state.json";

/// Nom de l'exe copié dans `update\<commit>\`.
pub const EXE_NAME: &str = "orchestrator.exe";

/// Préfixe des worktrees de build sous `work\`.
pub const BUILD_DIR_PREFIX: &str = "build-";

/// État de l'interface confié avant un redémarrage, sous le dossier de
/// données.
pub const RESTART_FILE: &str = "restart.json";

/// Taille maximale de [`RESTART_FILE`].
pub const RESTART_MAX_BYTES: usize = 1024 * 1024;

/// Âge maximal de [`RESTART_FILE`] : au-delà, il est ignoré (et effacé).
pub const RESTART_MAX_AGE: Duration = Duration::from_secs(15 * 60);

/// Repli : « Redémarrer quand même » permis après cette attente du repos.
pub const FORCE_AFTER: Duration = Duration::from_secs(10 * 60);

/// Délai maximal de la compilation (`npm ci` et `tauri build`, chacun).
pub const BUILD_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Délai maximal de `orchestrator.exe --version-json`.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(30);

/// Intervalle de sondage du repos des sessions en repli.
pub const IDLE_POLL: Duration = Duration::from_secs(1);

/// Millisecondes depuis l'epoch.
pub fn now_ms() -> u64 {
    super::pipeline::now_ms()
}

// --- Chemins ------------------------------------------------------------------

/// Dossiers de la compilation du cœur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorePaths {
    /// `%LOCALAPPDATA%\orchestrator`.
    pub data: PathBuf,
    /// Clone de l'app (source des worktrees de build).
    pub clone: PathBuf,
    /// `CARGO_TARGET_DIR` (par défaut `<data>\target`, partagé avec le
    /// pipeline).
    pub target: PathBuf,
}

impl CorePaths {
    pub fn new(data: PathBuf, clone: PathBuf) -> Self {
        let target = data.join("target");
        CorePaths {
            data,
            clone,
            target,
        }
    }

    pub fn update_dir(&self) -> PathBuf {
        self.data.join(UPDATE_DIR)
    }

    pub fn state_file(&self) -> PathBuf {
        self.update_dir().join(STATE_FILE)
    }

    /// `update\<commit>\orchestrator.exe`.
    pub fn exe_for(&self, commit: &str) -> PathBuf {
        self.update_dir().join(commit).join(EXE_NAME)
    }

    /// `work\` (même dossier que les worktrees du pipeline).
    pub fn work_root(&self) -> PathBuf {
        self.data.join("work")
    }

    /// `work\build-<12 premiers caractères du commit>`.
    pub fn worktree_for(&self, commit: &str) -> PathBuf {
        let short: String = commit.chars().take(12).collect();
        self.work_root().join(format!("{BUILD_DIR_PREFIX}{short}"))
    }

    pub fn restart_file(&self) -> PathBuf {
        self.data.join(RESTART_FILE)
    }
}

/// Commit acceptable dans un chemin : 7 à 64 chiffres hexadécimaux.
pub fn valid_commit(commit: &str) -> bool {
    (7..=64).contains(&commit.len()) && commit.chars().all(|c| c.is_ascii_hexdigit())
}

/// Deux désignations du même commit (l'une peut être abrégée) ; `unknown`
/// ne correspond à rien.
pub fn same_commit(a: &str, b: &str) -> bool {
    valid_commit(a) && valid_commit(b) && (a.starts_with(b) || b.starts_with(a))
}

// --- État persistant ----------------------------------------------------------

/// Exe compilé et vérifié.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltExe {
    /// Chemin de la copie, `update\<commit>\orchestrator.exe`.
    pub exe: String,
    /// SHA-256 de la copie, en hexadécimal minuscule.
    pub sha256: String,
    /// Identité lue par `--version-json` sur la copie.
    pub version: VersionInfo,
}

/// Phase de la compilation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum BuildPhase {
    /// Compilation en cours (reprise au démarrage si l'app a été fermée).
    Building,
    /// Exe prêt.
    Ready(BuiltExe),
    /// Échec ; `built` : exe déjà prêt quand l'échec vient du remplacement
    /// (`core_build_retry` le reprend sans recompiler s'il est intact).
    Failed {
        reason: String,
        built: Option<BuiltExe>,
    },
}

/// Contenu de `update\state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildRecord {
    pub commit: String,
    /// Début de la compilation (ms epoch).
    pub since: u64,
    pub phase: BuildPhase,
}

/// Lit `state.json` ; `None` s'il manque ou est illisible.
pub fn read_state(path: &Path) -> Option<BuildRecord> {
    let text = std::fs::read(path).ok()?;
    match serde_json::from_slice::<BuildRecord>(&text) {
        Ok(r) if valid_commit(&r.commit) => Some(r),
        Ok(r) => {
            tracing::warn!(commit = %r.commit, "update/state.json : commit invalide, ignoré");
            None
        }
        Err(e) => {
            tracing::warn!("update/state.json illisible, ignoré : {e}");
            None
        }
    }
}

/// Écriture atomique (fichier temporaire puis renommage).
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Écrit `state.json` (atomique).
pub fn write_state(path: &Path, rec: &BuildRecord) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(rec).map_err(std::io::Error::other)?;
    write_atomic(path, &bytes)
}

/// SHA-256 d'un fichier, en hexadécimal minuscule (lecture par blocs).
pub fn sha256_hex(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// L'exe `b` est toujours là, intact.
fn exe_intact(b: &BuiltExe) -> bool {
    sha256_hex(Path::new(&b.exe)).is_ok_and(|s| s == b.sha256)
}

// --- Place disque -------------------------------------------------------------

/// Place libre (octets) sur le disque de `path` (ou de son plus proche
/// ancêtre existant) ; `None` si inconnue.
pub type FreeSpace = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

/// Place libre réelle (`GetDiskFreeSpaceExW`, quota de l'utilisateur
/// compris).
pub fn disk_free(path: &Path) -> Option<u64> {
    let mut p = path;
    while !p.exists() {
        p = p.parent()?;
    }
    disk_free_existing(p)
}

#[cfg(windows)]
fn disk_free_existing(p: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free: u64 = 0;
    // SAFETY : chaîne terminée par zéro, pointeur de sortie valide ; les
    // deux autres sorties sont facultatives (nulles).
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
fn disk_free_existing(_p: &Path) -> Option<u64> {
    None
}

/// Message de la garde de place, `None` si la compilation peut partir.
pub fn space_refusal(target: &Path, free: Option<u64>, min: u64) -> Option<String> {
    const GO: f64 = 1024.0 * 1024.0 * 1024.0;
    match free {
        Some(f) if f < min => Some(format!(
            "place insuffisante sur le disque de {} : {:.1} Go libres, {:.0} Go requis pour \
             compiler le cœur",
            target.display(),
            f as f64 / GO,
            min as f64 / GO
        )),
        Some(_) => None,
        None => {
            tracing::warn!(
                "place libre inconnue sur le disque de {} : compilation tentée",
                target.display()
            );
            None
        }
    }
}

// --- Compilation --------------------------------------------------------------

/// Commandes de la compilation du cœur (injectables : les tests simulent le
/// build). `Err` : message lisible.
pub trait CoreBuilder: Send + Sync {
    /// `npm ci` dans `tree` (si `node_modules` ne peut pas être relié à celui
    /// du clone).
    fn install_deps<'a>(&'a self, tree: &'a Path) -> BoxFut<'a, Result<(), String>>;
    /// Compile l'exe de `tree` (commit `commit`) avec `CARGO_TARGET_DIR` =
    /// `target` ; renvoie le chemin de l'exe produit.
    fn build<'a>(
        &'a self,
        tree: &'a Path,
        target: &'a Path,
        commit: &'a str,
    ) -> BoxFut<'a, Result<PathBuf, String>>;
    /// Identité de l'exe (`<exe> --version-json`).
    fn version<'a>(&'a self, exe: &'a Path) -> BoxFut<'a, Result<VersionInfo, String>>;
}

/// Arguments de npm pour la compilation de l'exe.
pub const TAURI_BUILD_ARGS: &[&str] = &["run", "tauri", "build", "--", "--no-bundle"];

/// Environnement ajouté à la compilation : `CARGO_TARGET_DIR`,
/// `ORCH_BUILD_COMMIT` (commit annoncé par l'exe, même si git ne le
/// trouve pas), sorties sans couleur.
pub fn build_env(target: &Path, commit: &str) -> Vec<(String, String)> {
    vec![
        (
            "CARGO_TARGET_DIR".into(),
            target.to_string_lossy().into_owned(),
        ),
        ("ORCH_BUILD_COMMIT".into(), commit.to_string()),
        ("NO_COLOR".into(), "1".into()),
        ("FORCE_COLOR".into(), "0".into()),
        ("CARGO_TERM_COLOR".into(), "never".into()),
    ]
}

/// Exe produit par `tauri build` dans `target`.
pub fn built_exe_path(target: &Path) -> PathBuf {
    target
        .join("release")
        .join(format!("orchestrator{}", std::env::consts::EXE_SUFFIX))
}

/// Lit la sortie de `--version-json` (dernière ligne JSON).
pub fn parse_version_json(stdout: &str) -> Result<VersionInfo, String> {
    let line = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with('{'))
        .ok_or_else(|| "--version-json : aucune sortie JSON".to_string())?;
    serde_json::from_str(line).map_err(|e| format!("--version-json illisible : {e}"))
}

/// Compilation réelle : npm, `tauri build --no-bundle`, toolchain du
/// pipeline (`tools::program`, `tools::subprocess_path`).
#[derive(Debug, Clone)]
pub struct TauriBuilder {
    pub timeout: Duration,
}

impl Default for TauriBuilder {
    fn default() -> Self {
        TauriBuilder {
            timeout: BUILD_TIMEOUT,
        }
    }
}

impl TauriBuilder {
    async fn step(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(String, String)],
        what: &str,
    ) -> Result<(), String> {
        let mut c = git::command(super::tools::program(git::npm_program()));
        if let Some(path) = super::tools::subprocess_path() {
            c.env("PATH", path);
        }
        c.current_dir(dir).args(args);
        for (k, v) in env {
            c.env(k, v);
        }
        let out = git::run(c, self.timeout, what).await?;
        if out.ok {
            Ok(())
        } else {
            Err(format!("{what} a échoué :\n{}", out.tail(20)))
        }
    }
}

impl CoreBuilder for TauriBuilder {
    fn install_deps<'a>(&'a self, tree: &'a Path) -> BoxFut<'a, Result<(), String>> {
        Box::pin(async move {
            self.step(tree, &["ci", "--no-audit", "--no-fund"], &[], "npm ci")
                .await
        })
    }

    fn build<'a>(
        &'a self,
        tree: &'a Path,
        target: &'a Path,
        commit: &'a str,
    ) -> BoxFut<'a, Result<PathBuf, String>> {
        Box::pin(async move {
            self.step(
                tree,
                TAURI_BUILD_ARGS,
                &build_env(target, commit),
                "tauri build",
            )
            .await?;
            let exe = built_exe_path(target);
            if exe.is_file() {
                Ok(exe)
            } else {
                Err(format!(
                    "tauri build terminé sans exe ({} absent)",
                    exe.display()
                ))
            }
        })
    }

    fn version<'a>(&'a self, exe: &'a Path) -> BoxFut<'a, Result<VersionInfo, String>> {
        Box::pin(async move {
            let mut c = git::command(exe);
            c.arg(crate::host::VERSION_JSON_ARG);
            let out = git::run(c, VERSION_TIMEOUT, "--version-json").await?;
            if !out.ok {
                return Err(format!("--version-json a échoué : {}", out.tail(5)));
            }
            parse_version_json(&out.stdout)
        })
    }
}

/// `p` est une jonction (Windows) ou un lien symbolique.
fn is_link(p: &Path) -> bool {
    match std::fs::symlink_metadata(p) {
        Ok(m) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            }
            #[cfg(not(windows))]
            {
                m.file_type().is_symlink()
            }
        }
        Err(_) => false,
    }
}

/// Supprime le worktree de build `wt` du clone : la jonction `node_modules`
/// d'abord (jamais de suppression à travers elle), puis `git worktree
/// remove --force`, puis le dossier s'il reste. Vrai s'il a disparu.
pub async fn remove_build_tree(clone: &Path, wt: &Path) -> bool {
    let nm = wt.join("node_modules");
    if is_link(&nm) {
        if std::fs::remove_dir(&nm).is_err() {
            let _ = std::fs::remove_file(&nm);
        }
        if is_link(&nm) {
            tracing::warn!("jonction {} non retirée : worktree gardé", nm.display());
            return false;
        }
    }
    if wt.exists() {
        let wt_s = wt.to_string_lossy().into_owned();
        let _ = git(clone, &["worktree", "remove", "--force", &wt_s]).await;
        if wt.exists() {
            let _ = std::fs::remove_dir_all(wt);
        }
    }
    let _ = git(clone, &["worktree", "prune"]).await;
    !wt.exists()
}

// --- Hôte ---------------------------------------------------------------------

/// Identité de l'hôte de sessions en cours (son `HelloAck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostIdentity {
    pub host_fp: String,
    pub proto: u32,
}

/// Rattachement possible : même empreinte d'hôte et même protocole que
/// l'hôte en cours. Sans hôte : repli.
pub fn reattach(built: &VersionInfo, host: Option<&HostIdentity>) -> bool {
    host.is_some_and(|h| h.host_fp == built.host_fp && h.proto == built.proto)
}

/// Ce dont le redémarrage a besoin de l'hôte de sessions (client de l'hôte,
/// branché à l'étape F ; en local : pas d'hôte, pas de lanceur).
pub trait RestartHost: Send + Sync {
    /// Hôte en cours (`HelloAck` accepté) ; `None` : sessions dans l'app.
    fn identity(&self) -> Option<HostIdentity>;
    /// Toutes les sessions principales au repos (`Request::AllIdle`).
    fn all_idle(&self) -> BoxFut<'_, Result<bool, CoreError>>;
    /// Sessions gardées sans client pendant le redémarrage
    /// (`Request::HoldForRestart`).
    fn hold_for_restart(&self, within: Duration) -> BoxFut<'_, Result<(), CoreError>>;
    /// Lanceur de mise à jour de l'hôte (`Request::RunUpdate`).
    fn run_update(&self, update: RunUpdate) -> BoxFut<'_, Result<(), CoreError>>;
}

/// Appelé après un `RunUpdate` accepté : l'app doit se fermer (l'hôte
/// attend la fin de son pid avant de remplacer l'exe).
pub type OnInstalling = Arc<dyn Fn() + Send + Sync>;

// --- restart.json -------------------------------------------------------------

/// Contenu de `restart.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartFile {
    /// Identifiant donné au nouvel exe (`--restored <id>`).
    pub id: String,
    /// Écriture (ms epoch).
    pub written: u64,
    pub state: RestartState,
}

/// Identifiant de redémarrage acceptable (UUID ou équivalent).
pub fn valid_restart_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Écrit l'état des onglets dans `path` (au plus [`RESTART_MAX_BYTES`]) ;
/// renvoie l'identifiant de redémarrage. Un fichier encore valide garde son
/// identifiant (l'interface peut le réécrire avant `restart_now`).
pub fn write_restart(path: &Path, state: &RestartState, now: u64) -> Result<String, CoreError> {
    if state.tabs.is_empty() && state.active != 0 {
        return Err(CoreError::InvalidArgument(
            "onglet actif hors de la liste".into(),
        ));
    }
    if !state.tabs.is_empty() && state.active as usize >= state.tabs.len() {
        return Err(CoreError::InvalidArgument(
            "onglet actif hors de la liste".into(),
        ));
    }
    let id = peek_restart(path, now)
        .map(|f| f.id)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let file = RestartFile {
        id: id.clone(),
        written: now,
        state: state.clone(),
    };
    let bytes = serde_json::to_vec(&file).map_err(|e| CoreError::Io(e.to_string()))?;
    if bytes.len() > RESTART_MAX_BYTES {
        return Err(CoreError::InvalidArgument(format!(
            "état de l'interface trop grand pour le redémarrage : {} octets (au plus {})",
            bytes.len(),
            RESTART_MAX_BYTES
        )));
    }
    write_atomic(path, &bytes).map_err(|e| CoreError::Io(format!("{}: {e}", path.display())))?;
    Ok(id)
}

/// `restart.json` valide (taille, forme, âge) sans l'effacer.
pub fn peek_restart(path: &Path, now: u64) -> Option<RestartFile> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > RESTART_MAX_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > RESTART_MAX_BYTES {
        return None;
    }
    let f: RestartFile = serde_json::from_slice(&bytes).ok()?;
    let fresh = now.saturating_sub(f.written) <= RESTART_MAX_AGE.as_millis() as u64
        && f.written <= now.saturating_add(60_000);
    (fresh && valid_restart_id(&f.id)).then_some(f)
}

/// Lancement avec `--restored <id>` : état des onglets si `restart.json`
/// porte cet identifiant et a moins de [`RESTART_MAX_AGE`]. Le fichier est
/// effacé s'il est rendu, trop vieux, trop grand ou illisible ; gardé si
/// son identifiant est autre (redémarrage plus récent).
pub fn take_restart(path: &Path, id: &str, now: u64) -> Option<RestartState> {
    if !path.exists() {
        return None;
    }
    match peek_restart(path, now) {
        Some(f) if f.id == id => {
            let _ = std::fs::remove_file(path);
            Some(f.state)
        }
        Some(f) => {
            tracing::warn!(attendu = %id, trouve = %f.id, "restart.json d'un autre redémarrage : ignoré");
            None
        }
        None => {
            tracing::warn!("restart.json trop vieux, trop grand ou illisible : effacé");
            let _ = std::fs::remove_file(path);
            None
        }
    }
}

/// Identifiant donné par `--restored <id>` dans les arguments (avec ou sans
/// le nom du programme).
pub fn restored_arg<I: IntoIterator<Item = String>>(args: I) -> Option<String> {
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if a == crate::host::RESTORED_ARG {
            return it.next().filter(|id| valid_restart_id(id));
        }
    }
    None
}

/// Supprime `orchestrator.exe.old` laissé à côté de l'exe installé par le
/// lanceur de mise à jour (au démarrage suivant réussi). Vrai si supprimé.
pub fn remove_old_exe(installed: &Path) -> bool {
    let mut name = installed.as_os_str().to_owned();
    name.push(".old");
    let old = PathBuf::from(name);
    old.is_file() && std::fs::remove_file(&old).is_ok()
}

// --- Orchestration ------------------------------------------------------------

/// Attente du repos (repli).
#[derive(Debug, Clone)]
struct Waiting {
    commit: String,
    since: u64,
    started: Instant,
    gen: u64,
}

#[derive(Default)]
struct Inner {
    record: Option<BuildRecord>,
    /// Commit à compiler par la tâche en cours (le plus récent demandé).
    wanted: Option<String>,
    worker: bool,
    /// Annulation de la compilation en cours (commit remplacé).
    cancel: Option<tokio::sync::watch::Sender<bool>>,
    waiting: Option<Waiting>,
    installing: Option<String>,
    /// Un `restart_now` ou la tâche du repli décide ou installe : réservé
    /// par un test-et-pose sous ce verrou (pas de double `RunUpdate`).
    busy: bool,
    gen: u64,
}

/// Prédicat « un cycle `/ameliorer` est en cours ».
pub type ImproveRunning = Arc<dyn Fn() -> bool + Send + Sync>;

/// Réservation du redémarrage (`Inner::busy`), libérée au drop.
struct Busy(Arc<CoreUpdater>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.inner.lock().unwrap().busy = false;
    }
}

/// Se résout quand `rx` passe à vrai ; jamais si l'émetteur disparaît.
async fn cancelled(mut rx: tokio::sync::watch::Receiver<bool>) {
    if rx.wait_for(|c| *c).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Compilation du cœur et redémarrage (un par app).
pub struct CoreUpdater {
    paths: CorePaths,
    builder: Arc<dyn CoreBuilder>,
    free_space: FreeSpace,
    min_free: u64,
    host: Mutex<Option<Arc<dyn RestartHost>>>,
    on_installing: Mutex<Option<OnInstalling>>,
    improve_running: Mutex<Option<ImproveRunning>>,
    /// Commit de l'exe en cours (`build_info::BUILD_COMMIT`).
    current_commit: String,
    /// Exe installé à remplacer (celui de ce processus).
    installed: PathBuf,
    force_after: Duration,
    idle_poll: Duration,
    inner: Mutex<Inner>,
}

impl CoreUpdater {
    pub fn new(paths: CorePaths, builder: Arc<dyn CoreBuilder>) -> Self {
        CoreUpdater {
            paths,
            builder,
            free_space: Arc::new(disk_free),
            min_free: MIN_FREE_BYTES,
            host: Mutex::new(None),
            on_installing: Mutex::new(None),
            improve_running: Mutex::new(None),
            current_commit: crate::build_info::BUILD_COMMIT.to_string(),
            installed: std::env::current_exe().unwrap_or_default(),
            force_after: FORCE_AFTER,
            idle_poll: IDLE_POLL,
            inner: Mutex::new(Inner::default()),
        }
    }

    pub fn with_free_space(mut self, f: FreeSpace) -> Self {
        self.free_space = f;
        self
    }

    pub fn with_min_free(mut self, bytes: u64) -> Self {
        self.min_free = bytes;
        self
    }

    pub fn with_current_commit(mut self, commit: impl Into<String>) -> Self {
        self.current_commit = commit.into();
        self
    }

    pub fn with_installed(mut self, exe: PathBuf) -> Self {
        self.installed = exe;
        self
    }

    pub fn with_force_after(mut self, d: Duration) -> Self {
        self.force_after = d;
        self
    }

    pub fn with_idle_poll(mut self, d: Duration) -> Self {
        self.idle_poll = d;
        self
    }

    pub fn paths(&self) -> &CorePaths {
        &self.paths
    }

    /// Hôte de sessions vu par le redémarrage (remplaçable : client de
    /// l'hôte après sa connexion, étape F).
    pub fn set_host(&self, host: Arc<dyn RestartHost>) {
        *self.host.lock().unwrap() = Some(host);
    }

    /// Action après un `RunUpdate` accepté (fermeture de l'app).
    pub fn set_on_installing(&self, f: OnInstalling) {
        *self.on_installing.lock().unwrap() = Some(f);
    }

    /// Cycle `/ameliorer` en cours : relu juste avant chaque installation
    /// (un cycle lancé pendant l'attente du repos la reporte).
    pub fn set_improve_running(&self, f: ImproveRunning) {
        *self.improve_running.lock().unwrap() = Some(f);
    }

    fn improving(&self) -> bool {
        let f = self.improve_running.lock().unwrap().clone();
        f.is_some_and(|f| f())
    }

    fn host(&self) -> Option<Arc<dyn RestartHost>> {
        self.host.lock().unwrap().clone()
    }

    /// Un `RunUpdate` a été accepté (ou est en cours) : l'app se ferme pour
    /// être remplacée (à la sortie, ne pas arrêter les sessions de l'hôte
    /// en rattachement).
    pub fn is_installing(&self) -> bool {
        self.inner.lock().unwrap().installing.is_some()
    }

    /// Enregistrement courant (`state.json` en mémoire).
    pub fn record(&self) -> Option<BuildRecord> {
        self.inner.lock().unwrap().record.clone()
    }

    /// Commit compilé ou à compiler qui attend une relance.
    pub fn pending_commit(&self) -> Option<String> {
        self.record().map(|r| r.commit)
    }

    /// État pour `UiInfo::core_update` (mémoire seulement : appelé toutes
    /// les 2 s par l'interface).
    pub fn status(&self) -> CoreUpdateStatus {
        let identity = self.host().and_then(|h| h.identity());
        let g = self.inner.lock().unwrap();
        if let Some(c) = &g.installing {
            return CoreUpdateStatus::Installing { commit: c.clone() };
        }
        if let Some(w) = &g.waiting {
            return CoreUpdateStatus::WaitingIdle {
                commit: w.commit.clone(),
                since: w.since,
                force_after_ms: self.force_after.as_millis() as u64,
            };
        }
        match &g.record {
            None => CoreUpdateStatus::Idle,
            Some(r) => match &r.phase {
                BuildPhase::Building => CoreUpdateStatus::Building {
                    commit: r.commit.clone(),
                    since: r.since,
                },
                BuildPhase::Ready(b) => CoreUpdateStatus::Ready {
                    commit: r.commit.clone(),
                    reattach: reattach(&b.version, identity.as_ref()),
                },
                BuildPhase::Failed { reason, .. } => CoreUpdateStatus::Failed {
                    commit: r.commit.clone(),
                    reason: reason.clone(),
                },
            },
        }
    }

    fn save(&self, rec: &BuildRecord) {
        if let Err(e) = write_state(&self.paths.state_file(), rec) {
            tracing::warn!("update/state.json non écrit : {e}");
        }
    }

    fn set_record(&self, rec: BuildRecord) {
        let mut g = self.inner.lock().unwrap();
        self.save(&rec);
        g.record = Some(rec);
    }

    /// « Relance requise » pour `commit` : compilation en tâche de fond,
    /// sauf si ce commit est déjà compilé, en cours ou en échec (voir
    /// [`CoreUpdater::retry`]), ou si l'exe en cours est déjà ce commit.
    /// Une compilation d'un autre commit en cours est interrompue. Vrai si
    /// une compilation est lancée.
    pub fn request(self: &Arc<Self>, commit: &str) -> bool {
        if !valid_commit(commit) {
            tracing::warn!(commit, "compilation du cœur : commit invalide");
            return false;
        }
        if same_commit(commit, &self.current_commit) {
            return false;
        }
        {
            let g = self.inner.lock().unwrap();
            if g.installing.is_some() || g.busy {
                return false;
            }
            if g.record.as_ref().is_some_and(|r| r.commit == commit) {
                return false;
            }
        }
        self.start(commit);
        true
    }

    /// Lance (ou reprend) la compilation de `commit` ; interrompt celle en
    /// cours (jeton d'annulation : son futur est abandonné, npm et cargo
    /// tués avec leur Job Object).
    fn start(self: &Arc<Self>, commit: &str) {
        let rec = BuildRecord {
            commit: commit.to_string(),
            since: now_ms(),
            phase: BuildPhase::Building,
        };
        let spawn = {
            let mut g = self.inner.lock().unwrap();
            self.save(&rec);
            g.record = Some(rec);
            g.waiting = None;
            g.wanted = Some(commit.to_string());
            if let Some(tx) = &g.cancel {
                let _ = tx.send(true);
            }
            !std::mem::replace(&mut g.worker, true)
        };
        tracing::info!(commit, "compilation du cœur demandée");
        if spawn {
            let me = self.clone();
            tokio::spawn(async move { me.work().await });
        }
    }

    /// Tâche de compilation : compile le dernier commit demandé, jusqu'à ce
    /// qu'aucun ne reste.
    async fn work(self: Arc<Self>) {
        loop {
            let (commit, rx) = {
                let mut g = self.inner.lock().unwrap();
                match g.wanted.take() {
                    Some(c) => {
                        let (tx, rx) = tokio::sync::watch::channel(false);
                        g.cancel = Some(tx);
                        (c, rx)
                    }
                    None => {
                        g.worker = false;
                        g.cancel = None;
                        return;
                    }
                }
            };
            let since = self
                .record()
                .filter(|r| r.commit == commit)
                .map_or_else(now_ms, |r| r.since);
            let started = Instant::now();
            let res = tokio::select! {
                r = self.compile(&commit) => Some(r),
                () = cancelled(rx) => None,
            };
            let Some(res) = res else {
                // Futur abandonné : processus tués (Job Object) ; le
                // worktree et la copie partielle sont supprimés ici.
                tracing::info!(commit, "compilation du cœur interrompue : commit remplacé");
                remove_build_tree(&self.paths.clone, &self.paths.worktree_for(&commit)).await;
                let _ = std::fs::remove_dir_all(self.paths.update_dir().join(&commit));
                continue;
            };
            match &res {
                Ok(b) => tracing::info!(
                    commit,
                    secs = started.elapsed().as_secs(),
                    sha256 = %b.sha256,
                    host_fp = %b.version.host_fp,
                    "cœur compilé"
                ),
                Err(e) => tracing::warn!(commit, "compilation du cœur en échec : {e}"),
            }
            let ok = res.is_ok();
            let kept = {
                // Test « remplacé » et pose du résultat sous le même verrou.
                let mut g = self.inner.lock().unwrap();
                if g.wanted.is_some() {
                    false
                } else {
                    let rec = BuildRecord {
                        commit: commit.clone(),
                        since,
                        phase: match res {
                            Ok(b) => BuildPhase::Ready(b),
                            Err(reason) => BuildPhase::Failed {
                                reason,
                                built: None,
                            },
                        },
                    };
                    self.save(&rec);
                    g.record = Some(rec);
                    true
                }
            };
            if !kept {
                // Un commit plus récent attend : celui-ci est abandonné.
                let _ = std::fs::remove_dir_all(self.paths.update_dir().join(&commit));
            } else if ok {
                self.remove_other_updates(&commit);
            }
        }
    }

    /// Supprime les dossiers `update\<autre commit>`.
    fn remove_other_updates(&self, keep: &str) {
        let Ok(entries) = std::fs::read_dir(self.paths.update_dir()) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name != keep && valid_commit(&name) && e.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// Garde de place, worktree, dépendances, build, copie, `--version-json`
    /// ; worktree supprimé dans tous les cas.
    async fn compile(&self, commit: &str) -> Result<BuiltExe, String> {
        let p = &self.paths;
        let _ = std::fs::create_dir_all(&p.target);
        if let Some(why) = space_refusal(&p.target, (self.free_space)(&p.target), self.min_free) {
            return Err(why);
        }
        if !p.clone.join(".git").exists() {
            return Err(format!("clone de l'app absent ({})", p.clone.display()));
        }
        let wt = p.worktree_for(commit);
        if !remove_build_tree(&p.clone, &wt).await {
            return Err(format!(
                "worktree de build {} resté d'une compilation précédente, non supprimé",
                wt.display()
            ));
        }
        std::fs::create_dir_all(p.work_root()).map_err(|e| format!("dossier work : {e}"))?;
        let wt_s = wt.to_string_lossy().into_owned();
        git(&p.clone, &["worktree", "add", "--detach", &wt_s, commit])
            .await
            .map_err(|e| format!("worktree de build : {e}"))?;
        let res = self.compile_in(&wt, commit).await;
        if !remove_build_tree(&p.clone, &wt).await {
            tracing::warn!("worktree de build {} non supprimé", wt.display());
        }
        res
    }

    async fn compile_in(&self, wt: &Path, commit: &str) -> Result<BuiltExe, String> {
        let p = &self.paths;
        // `node_modules` : jonction vers celui du clone si les dépendances
        // sont les mêmes et que le clone est à jour (témoin du dernier
        // `npm ci`), avec un bail tenu jusqu'à la fin du build (le pipeline
        // ne relance pas `npm ci` dans le clone pendant ce temps) ; sinon
        // `npm ci` dans le worktree de build.
        let clone_nm = p.clone.join("node_modules");
        let lock = |d: &Path| std::fs::read(d.join("package-lock.json")).ok();
        let wt_lock = lock(wt);
        let lease = if clone_nm.is_dir() && wt_lock.is_some() && lock(&p.clone) == wt_lock {
            super::pipeline::lease_clone_deps(&p.clone)
        } else {
            None
        };
        if lease.is_some() {
            super::pipeline::link_dir(&wt.join("node_modules"), &clone_nm).await?;
        } else {
            self.builder
                .install_deps(wt)
                .await
                .map_err(|e| format!("dépendances : {e}"))?;
        }
        let produced = self.builder.build(wt, &p.target, commit).await?;
        let dir = p.update_dir().join(commit);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{} : {e}", dir.display()))?;
        let dest = p.exe_for(commit);
        let tmp = dest.with_extension("exe.tmp");
        std::fs::copy(&produced, &tmp).map_err(|e| format!("copie de l'exe compilé : {e}"))?;
        let _ = std::fs::remove_file(&dest);
        std::fs::rename(&tmp, &dest).map_err(|e| format!("copie de l'exe compilé : {e}"))?;
        let sha256 = sha256_hex(&dest).map_err(|e| format!("SHA-256 de l'exe : {e}"))?;
        let version = self.builder.version(&dest).await?;
        if !same_commit(&version.build_commit, commit) {
            return Err(format!(
                "l'exe compilé annonce le commit {} au lieu de {commit}",
                version.build_commit
            ));
        }
        Ok(BuiltExe {
            exe: dest.to_string_lossy().into_owned(),
            sha256,
            version,
        })
    }

    /// `commit` est l'exe en cours ou plus ancien que lui : ascendance git
    /// dans le clone, sinon (historiques divergents) date du commit. Faux
    /// si l'un des deux est inconnu du clone (on ne jette rien).
    pub async fn not_newer_than_current(&self, commit: &str) -> bool {
        if same_commit(commit, &self.current_commit) {
            return true;
        }
        if !valid_commit(&self.current_commit) {
            return false;
        }
        let clone = &self.paths.clone;
        let (Some(a), Some(b)) = (
            git::resolve(clone, commit).await,
            git::resolve(clone, &self.current_commit).await,
        ) else {
            return false;
        };
        if a == b {
            return true;
        }
        let ancestor = |x: &str, y: &str| {
            let (x, y) = (x.to_string(), y.to_string());
            async move {
                git::git_ok(clone, &["merge-base", "--is-ancestor", &x, &y])
                    .await
                    .unwrap_or(false)
            }
        };
        if ancestor(&a, &b).await {
            return true;
        }
        if ancestor(&b, &a).await {
            return false;
        }
        let date = |c: String| async move {
            git(clone, &["show", "-s", "--format=%ct", &c])
                .await
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
        };
        match (date(a).await, date(b).await) {
            (Some(da), Some(db)) => da <= db,
            _ => false,
        }
    }

    /// Démarrage : relit `update\state.json`, supprime les worktrees de
    /// build restés, reprend une compilation inachevée (ou un exe prêt
    /// disparu), oublie une mise à jour déjà appliquée ou plus ancienne que
    /// l'exe en cours. Renvoie le commit qui attend une relance.
    pub async fn resume(self: &Arc<Self>) -> Option<String> {
        let busy = self.inner.lock().unwrap().worker;
        if !busy {
            self.clear_build_trees().await;
        }
        let rec = read_state(&self.paths.state_file())?;
        if self.not_newer_than_current(&rec.commit).await {
            tracing::info!(
                commit = %rec.commit,
                current = %self.current_commit,
                "mise à jour du cœur appliquée ou dépassée : update/ vidé"
            );
            let _ = std::fs::remove_dir_all(self.paths.update_dir());
            self.inner.lock().unwrap().record = None;
            return None;
        }
        let commit = rec.commit.clone();
        match &rec.phase {
            BuildPhase::Building => {
                tracing::info!(commit, "compilation du cœur inachevée : reprise");
                self.start(&commit);
            }
            BuildPhase::Ready(b) if !exe_intact(b) => {
                tracing::warn!(commit, "exe compilé absent ou modifié : recompilation");
                self.start(&commit);
            }
            _ => self.inner.lock().unwrap().record = Some(rec),
        }
        Some(commit)
    }

    /// Supprime les worktrees `work\build-*` (aucune compilation en cours).
    async fn clear_build_trees(&self) {
        let Ok(entries) = std::fs::read_dir(self.paths.work_root()) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(BUILD_DIR_PREFIX) && e.file_type().is_ok_and(|t| t.is_dir()) {
                let removed = remove_build_tree(&self.paths.clone, &e.path()).await;
                tracing::info!(removed, "worktree de build resté : {name}");
            }
        }
    }

    /// `core_build_retry` : après un échec, reprend l'exe prêt s'il est
    /// intact (échec du remplacement), sinon recompile.
    pub fn retry(self: &Arc<Self>) -> Result<CoreUpdateStatus, CoreError> {
        let rec = self.record();
        match rec {
            None => Err(CoreError::InvalidArgument(
                "aucune compilation du cœur à relancer".into(),
            )),
            Some(BuildRecord {
                commit,
                since,
                phase: BuildPhase::Failed { built, .. },
            }) => {
                match built.filter(exe_intact) {
                    Some(b) => self.set_record(BuildRecord {
                        commit,
                        since,
                        phase: BuildPhase::Ready(b),
                    }),
                    None => self.start(&commit),
                }
                Ok(self.status())
            }
            Some(_) => Ok(self.status()),
        }
    }

    /// Exe prêt, vérifié (SHA-256) ; sinon passe en échec.
    fn ready_exe(&self) -> Result<(String, BuiltExe), CoreError> {
        let rec = self.record();
        let Some(BuildRecord {
            commit,
            since,
            phase: BuildPhase::Ready(b),
        }) = rec
        else {
            return Err(CoreError::InvalidArgument(
                "aucun exe compilé prêt pour le redémarrage".into(),
            ));
        };
        if !exe_intact(&b) {
            let reason = format!("exe compilé absent ou modifié ({})", b.exe);
            self.set_record(BuildRecord {
                commit,
                since,
                phase: BuildPhase::Failed {
                    reason: reason.clone(),
                    built: None,
                },
            });
            return Err(CoreError::Io(reason));
        }
        Ok((commit, b))
    }

    /// Réserve le redémarrage (test-et-pose sous verrou) ; `None` si un
    /// autre appel décide ou installe déjà.
    fn reserve(self: &Arc<Self>) -> Option<Busy> {
        let mut g = self.inner.lock().unwrap();
        if g.busy || g.installing.is_some() {
            return None;
        }
        g.busy = true;
        Some(Busy(self.clone()))
    }

    /// `restart_now` : redémarre sur l'exe prêt. Refusé pendant un cycle
    /// `/ameliorer` non terminé (`improve_running`, ou le prédicat de
    /// [`CoreUpdater::set_improve_running`]) et pendant un autre
    /// `restart_now` ou une installation. Rattachement : hôte prévenu
    /// (`HoldForRestart`), puis `RunUpdate`. Repli : `RunUpdate` dès que
    /// toutes les sessions sont au repos (attente en tâche de fond, état
    /// `WaitingIdle`) ; `force` permis après [`FORCE_AFTER`] d'attente.
    pub async fn restart_now(
        self: &Arc<Self>,
        force: bool,
        improve_running: bool,
    ) -> Result<CoreUpdateStatus, CoreError> {
        if improve_running || self.improving() {
            return Err(CoreError::InvalidArgument(
                "amélioration en cours : attendre sa fin (ou l'annuler) avant de redémarrer".into(),
            ));
        }
        let Some(_busy) = self.reserve() else {
            return Err(CoreError::InvalidArgument(
                "redémarrage déjà en cours".into(),
            ));
        };
        let (commit, built) = self.ready_exe()?;
        let host = self.host();
        let identity = host.as_ref().and_then(|h| h.identity());
        if reattach(&built.version, identity.as_ref()) {
            self.install(&commit, true).await?;
            return Ok(self.status());
        }
        // Repli.
        let waiting = self.inner.lock().unwrap().waiting.clone();
        if let Some(w) = waiting.filter(|w| w.commit == commit) {
            if !force {
                return Ok(self.status());
            }
            if w.started.elapsed() < self.force_after {
                return Err(CoreError::InvalidArgument(format!(
                    "« Redémarrer quand même » permis après {} min d'attente du repos",
                    self.force_after.as_secs() / 60
                )));
            }
            tracing::warn!(commit, "redémarrage forcé : tours en cours perdus");
            self.install(&commit, false).await?;
            return Ok(self.status());
        }
        let idle = match &host {
            Some(h) => h.all_idle().await?,
            None => true,
        };
        if idle {
            self.install(&commit, false).await?;
            return Ok(self.status());
        }
        let gen = {
            let mut g = self.inner.lock().unwrap();
            g.gen += 1;
            g.waiting = Some(Waiting {
                commit: commit.clone(),
                since: now_ms(),
                started: Instant::now(),
                gen: g.gen,
            });
            g.gen
        };
        tracing::info!(
            commit,
            "redémarrage en repli : attente du repos des sessions"
        );
        let me = self.clone();
        tokio::spawn(async move { me.wait_idle_then_install(gen, commit).await });
        Ok(self.status())
    }

    /// L'attente du repos de génération `gen` est toujours la courante.
    fn waiting_gen(&self, gen: u64) -> bool {
        self.inner
            .lock()
            .unwrap()
            .waiting
            .as_ref()
            .is_some_and(|w| w.gen == gen)
    }

    /// Tâche du repli : sonde le repos et installe dès qu'il est atteint ;
    /// reporte tant qu'un cycle `/ameliorer` tourne ou qu'un `restart_now`
    /// décide.
    async fn wait_idle_then_install(self: Arc<Self>, gen: u64, commit: String) {
        loop {
            tokio::time::sleep(self.idle_poll).await;
            if !self.waiting_gen(gen) {
                return;
            }
            if self.improving() {
                continue;
            }
            let idle = match self.host() {
                Some(h) => h.all_idle().await.unwrap_or_else(|e| {
                    tracing::warn!("repos des sessions illisible : {e}");
                    false
                }),
                None => true,
            };
            if !idle {
                continue;
            }
            let Some(_busy) = self.reserve() else {
                continue;
            };
            // Revérifié sous réservation, juste avant l'installation.
            if !self.waiting_gen(gen) {
                return;
            }
            if self.improving() {
                continue;
            }
            if let Err(e) = self.install(&commit, false).await {
                tracing::warn!(commit, "redémarrage après le repos impossible : {e}");
            }
            return;
        }
    }

    /// `RunUpdate` à l'hôte (après `HoldForRestart` en rattachement), puis
    /// [`OnInstalling`]. Juste avant : cycle `/ameliorer` revérifié, exe
    /// revérifié (SHA-256, toujours `commit`). Échec du `RunUpdate` : état
    /// `Failed` (exe gardé pour `core_build_retry`) et, en rattachement,
    /// maintien de l'hôte libéré par `HoldForRestart(0)` : le protocole
    /// figé n'a pas de requête d'annulation ; une nouvelle annonce de durée
    /// nulle remplace la précédente (le client reste connecté, ses sessions
    /// ne sont donc pas orphelines).
    async fn install(&self, commit: &str, hold: bool) -> Result<(), CoreError> {
        if self.improving() {
            return Err(CoreError::InvalidArgument(
                "amélioration en cours : redémarrage reporté".into(),
            ));
        }
        let checked = self.ready_exe().and_then(|(ready, built)| {
            if ready == commit {
                Ok(built)
            } else {
                Err(CoreError::InvalidArgument(format!(
                    "l'exe prêt est {ready}, pas {commit}"
                )))
            }
        });
        let built = match checked {
            Ok(b) => b,
            Err(e) => {
                // Plus rien à installer : fin de l'attente du repos.
                self.inner.lock().unwrap().waiting = None;
                return Err(e);
            }
        };
        {
            let mut g = self.inner.lock().unwrap();
            g.waiting = None;
            g.installing = Some(commit.to_string());
        }
        let restart_id = peek_restart(&self.paths.restart_file(), now_ms())
            .map(|f| f.id)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let update = RunUpdate {
            exe: built.exe.clone(),
            sha256: built.sha256.clone(),
            installed: self.installed.to_string_lossy().into_owned(),
            restart_id,
            old_pid: std::process::id(),
        };
        let res = match self.host() {
            None => Err(CoreError::Unsupported(
                "hôte de sessions indisponible : pas de lanceur pour remplacer l'exe".into(),
            )),
            Some(h) => {
                let held = if hold {
                    h.hold_for_restart(RESTART_HOLD_MAX).await
                } else {
                    Ok(())
                };
                match held {
                    Err(e) => Err(e),
                    Ok(()) => {
                        let r = h.run_update(update).await;
                        if r.is_err() && hold {
                            if let Err(e) = h.hold_for_restart(Duration::ZERO).await {
                                tracing::warn!("maintien de l'hôte non libéré : {e}");
                            }
                        }
                        r
                    }
                }
            }
        };
        match res {
            Ok(()) => {
                tracing::info!(
                    commit,
                    reattach = hold,
                    "remplacement de l'exe confié à l'hôte"
                );
                let cb = self.on_installing.lock().unwrap().clone();
                if let Some(cb) = cb {
                    cb();
                }
                Ok(())
            }
            Err(e) => {
                let since = self.record().map_or_else(now_ms, |r| r.since);
                let mut g = self.inner.lock().unwrap();
                g.installing = None;
                let rec = BuildRecord {
                    commit: commit.to_string(),
                    since,
                    phase: BuildPhase::Failed {
                        reason: format!("remplacement de l'exe : {e}"),
                        built: Some(built),
                    },
                };
                self.save(&rec);
                g.record = Some(rec);
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commits_and_ids() {
        assert!(valid_commit("0123abc"));
        assert!(!valid_commit("unknown"));
        assert!(!valid_commit("../../x"));
        assert!(same_commit("0123abcd", "0123abcdef0123"));
        assert!(!same_commit("0123abcd", "unknown"));
        assert!(valid_restart_id(&uuid::Uuid::new_v4().to_string()));
        assert!(!valid_restart_id("../x"));
        assert!(!valid_restart_id(""));
    }

    #[test]
    fn version_json_is_parsed_from_the_last_json_line() {
        let v = crate::build_info::version_info();
        let out = format!("bruit\n{}\n", serde_json::to_string(&v).unwrap());
        assert_eq!(parse_version_json(&out).unwrap(), v);
        assert!(parse_version_json("rien").is_err());
        assert!(parse_version_json("{pas du json").is_err());
    }

    #[test]
    fn build_command_is_tauri_build_without_bundle() {
        assert_eq!(
            TAURI_BUILD_ARGS,
            &["run", "tauri", "build", "--", "--no-bundle"]
        );
        let env = build_env(Path::new("T"), "abc1234");
        assert!(env.contains(&("CARGO_TARGET_DIR".into(), "T".into())));
        assert!(env.contains(&("ORCH_BUILD_COMMIT".into(), "abc1234".into())));
        assert!(built_exe_path(Path::new("T")).starts_with(Path::new("T").join("release")));
    }

    #[test]
    fn space_guard() {
        let t = Path::new("T");
        assert!(space_refusal(t, Some(MIN_FREE_BYTES), MIN_FREE_BYTES).is_none());
        let why = space_refusal(t, Some(3 * 1024 * 1024 * 1024), MIN_FREE_BYTES).unwrap();
        assert!(
            why.contains("3.0 Go libres") && why.contains("10 Go requis"),
            "{why}"
        );
        assert!(space_refusal(t, None, MIN_FREE_BYTES).is_none());
        // Disque réel : une valeur est lue sous Windows.
        if cfg!(windows) {
            assert!(disk_free(&std::env::temp_dir().join("absent").join("x")).is_some());
        }
    }

    #[test]
    fn reattach_needs_same_host_fp_and_proto() {
        let v = crate::build_info::version_info();
        let same = HostIdentity {
            host_fp: v.host_fp.clone(),
            proto: v.proto,
        };
        assert!(reattach(&v, Some(&same)));
        assert!(!reattach(&v, None));
        let other_fp = HostIdentity {
            host_fp: "ffffffffffffffff".into(),
            ..same.clone()
        };
        assert!(!reattach(&v, Some(&other_fp)));
        let other_proto = HostIdentity {
            proto: v.proto + 1,
            ..same
        };
        assert!(!reattach(&v, Some(&other_proto)));
    }

    #[test]
    fn restored_argument() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            restored_arg(a(&["app.exe", "--restored", "abc-1"])),
            Some("abc-1".into())
        );
        assert_eq!(restored_arg(a(&["app.exe", "."])), None);
        assert_eq!(restored_arg(a(&["--restored"])), None);
        assert_eq!(restored_arg(a(&["--restored", "../x"])), None);
    }
}
