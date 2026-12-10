//! Commandes Tauri de l'auto-amélioration (J14, spec décisions 15 à 19) et
//! branchement du cycle sur l'app (étape 5). `attach_sessions` est dans
//! `commands.rs` (sessions).
//!
//! - [`setup`] (appelé par `lib.rs`) : configuration du clone, état
//!   `Cloning`, `ensure_clone` en tâche de fond (worktrees jetables des
//!   tests nettoyés, worktrees `auto/…` non fusionnés signalés), puis
//!   `cleanup_merged` ; cycle [`Pipeline`] partagé (un seul à la fois) géré
//!   par Tauri ([`Improver`]).
//! - [`AppHost`] : le [`PipelineHost`] réel. Jalon J16 : une conversation
//!   par cycle (`AppState::improve_conversation`, clé = `id` du cycle), un
//!   processus `claude.exe` par tour (`AppState::run_improve_turn` :
//!   `--session-id` puis `--resume`, outils git dangereux refusés, git sans
//!   réseau ni hooks, environnement en liste blanche), arrêté à la fin de
//!   chaque tour ou à l'abandon du futur ; lignes d'état `notice`
//!   `improve.*` (`note`) ; bascule d'interface par `UiHost` (empreinte du
//!   contrat vérifiée avant d'activer, signal « prêt » attendu, nettoyage).
//! - [`LockingToolchain`] : la toolchain npm réelle, avec le verrou de build
//!   `UiHost::build_lock` tenu pendant le `vite build`.
//! - J17 (étape C) : [`CoreUpdate`], compilation du cœur en arrière-plan
//!   après une « relance requise » (`selfupdate::corebuild`), reprise au
//!   démarrage, `UiInfo::core_update`, commandes `prepare_restart`,
//!   `restart_now` et `core_build_retry` ; [`take_restored`] pour
//!   `LaunchInfo::restored` (branché par l'étape F).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, Runtime, State};

use super::backend::SessionBackend;
use super::commands::AppState;
use super::events::NoticeLevel;
use super::types::{
    CoreError, CoreUpdateStatus, HostState, ImproveStatus, ImproveStep, PushStatus, RepoStatus,
    RestartState, SessionKey, UiInfo, UiSource, IMPROVE_EVENT,
};
use crate::process::locate::{display_path, locate_claude};
use crate::process::spawn::LaunchOptions;
use crate::process::supervisor::SessionConfig;
use crate::selfupdate::corebuild::{
    self, CorePaths, CoreUpdater, HostIdentity, RestartHost, TauriBuilder,
};
use crate::selfupdate::pipeline::{self, NpmToolchain, Toolchain};
use crate::selfupdate::{
    BoxFut, ImproveOutcome, ImproveRequest, Pipeline, PipelineHost, RepoConfig, SelfUpdate,
    StatusSink, TurnEnd, MAX_AUTO_ATTEMPTS,
};
use crate::ui::{UiHost, READY_TIMEOUT};

/// Durée maximale du tour de la session d'amélioration.
pub const IMPROVE_SESSION_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Outils refusés à la session d'amélioration (relecture de sécurité de
/// l'étape 3, puis relectures finales) : `git push` sous ses formes
/// écrites (`git push`, `git -C … push`, `git --… push`, `git -c`,
/// `git.exe`), les identifiants (`git credential`, `credential-manager`),
/// la configuration passée autrement (`git --config-env`,
/// `GIT_CONFIG_PARAMETERS`, `GIT_ALLOW_PROTOCOL`), `gh`, `ssh`, `curl`, les
/// dépôts distants, `git config`, les sous-modules, les worktrees, les
/// références à la main ; et pas de question (personne ne la verrait).
/// Refus tenus en `bypassPermissions`, jokers `*` acceptés par le CLI
/// 2.1.326 (vérifié, test `improve_live`). Ce filtre porte sur le texte des
/// commandes : il ne voit pas un `git push` lancé par un autre programme
/// (`cmd /c`, `node -e`), qui échoue sur l'environnement de
/// [`improve_env`]. Ce n'est pas une isolation : la session garde les droits
/// Windows de l'utilisateur (spec, décision 17).
///
/// Formes précises plutôt que `git * push*` : celle-ci refusait aussi
/// `git commit -m "…push…"` ou `git grep push` (le prompt demande de passer
/// un tel message par `git commit -F`).
pub const DISALLOWED_TOOLS: &[&str] = &[
    "Bash(git push:*)",
    "Bash(git push*)",
    "Bash(git -C * push*)",
    "Bash(git --* push*)",
    "Bash(git -c*)",
    "Bash(*git -c *)",
    "Bash(*git.exe*)",
    "Bash(git credential*)",
    "Bash(*credential-manager*)",
    "Bash(git --config-env*)",
    "Bash(*GIT_CONFIG_PARAMETERS*)",
    "Bash(*GIT_ALLOW_PROTOCOL*)",
    "Bash(git remote:*)",
    "Bash(git config:*)",
    "Bash(git submodule:*)",
    "Bash(git worktree:*)",
    "Bash(git update-ref:*)",
    "Bash(git branch -f:*)",
    "Bash(gh:*)",
    "Bash(ssh:*)",
    "Bash(curl:*)",
    "AskUserQuestion",
];

/// Préfixes d'URL réécrits en `no-push://` pour tout push
/// (`url.no-push://.pushInsteadOf`) : un push vers une URL explicite échoue
/// aussi.
pub const PUSH_PREFIXES: &[&str] = &["https://", "http://", "ssh://", "git@", "git://", "file://"];

/// Liste blanche de l'environnement hérité par la session d'amélioration
/// (noms sans casse, `*` final = préfixe) : le système, les dossiers de
/// l'utilisateur et ce dont `claude.exe` a besoin pour joindre l'API. Le
/// CLI s'authentifie par `%USERPROFILE%\.claude\.credentials.json`
/// (`USERPROFILE`), ou par une clé `ANTHROPIC_*` ; `CLAUDE_CONFIG_DIR` et
/// `CLAUDE_CODE_GIT_BASH_PATH` s'ils sont réglés ; mandataire et autorités
/// de certification pour les réseaux d'entreprise. Rien d'autre : ni jeton
/// (`GH_TOKEN`…), ni agent SSH, ni variable git de l'utilisateur. La session
/// principale reçoit tout l'environnement (inchangé).
pub const IMPROVE_ENV_ALLOW: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramFiles*",
    "ProgramW6432",
    "CommonProgramFiles*",
    "CommonProgramW6432",
    "ProgramData",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_*",
    "OS",
    "ANTHROPIC_*",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_CODE_GIT_BASH_PATH",
    "NVM_HOME",
    "NVM_SYMLINK",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "NODE_EXTRA_CA_CERTS",
];

/// Environnement de la session d'amélioration : git sans SSH ni invite ni
/// aide à la saisie d'identifiants, sans configuration système ni globale
/// (`global_config` : fichier vide hors dépôt ; le clone porte son identité
/// de commit en local, `repo::configure`), donc sans gestionnaire
/// d'identifiants ; sans hooks ; aucun transport permis
/// (`protocol.allow=never`, `ext::` compris) et tout push réécrit vers
/// `no-push://`.
pub fn improve_env(global_config: &Path) -> Vec<(String, String)> {
    let mut config: Vec<(&str, &str)> = vec![
        ("core.hooksPath", "NUL"),
        ("protocol.ext.allow", "never"),
        ("protocol.allow", "never"),
    ];
    config.extend(
        PUSH_PREFIXES
            .iter()
            .map(|p| ("url.no-push://.pushInsteadOf", *p)),
    );
    let mut env: Vec<(String, String)> = [
        ("GIT_SSH_COMMAND", "false"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GCM_INTERACTIVE", "never"),
        ("GIT_ASKPASS", ""),
        ("SSH_ASKPASS", ""),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    if let Some(path) = crate::selfupdate::tools::subprocess_path() {
        // PATH enrichi (Node, cargo, registre) : le PATH hérité peut être
        // périmé ; appliqué après la liste blanche.
        env.push(("PATH".into(), path));
    }
    env.push((
        "GIT_CONFIG_GLOBAL".into(),
        global_config.to_string_lossy().into_owned(),
    ));
    env.push(("GIT_CONFIG_COUNT".into(), config.len().to_string()));
    for (i, (k, v)) in config.iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{i}"), k.to_string()));
        env.push((format!("GIT_CONFIG_VALUE_{i}"), v.to_string()));
    }
    env
}

/// Fichier de configuration git globale (vide) de la session
/// d'amélioration : `%LOCALAPPDATA%\orchestrator\improve.gitconfig`, remis à
/// vide avant chaque session.
pub fn empty_global_config() -> std::io::Result<PathBuf> {
    let dir = crate::selfupdate::data_dir().unwrap_or_else(std::env::temp_dir);
    std::fs::create_dir_all(&dir)?;
    let p = dir.join("improve.gitconfig");
    std::fs::write(&p, b"")?;
    Ok(p)
}

/// Options de lancement de la session d'amélioration (`model` : clé
/// `improve_model` de `config.json`, sinon le modèle par défaut du CLI ;
/// `global_config` : voir [`improve_env`]).
pub fn improve_launch_options(model: Option<String>, global_config: &Path) -> LaunchOptions {
    let mut extra_args = vec!["--disallowedTools".to_string()];
    extra_args.extend(DISALLOWED_TOOLS.iter().map(|t| t.to_string()));
    LaunchOptions {
        resume: None,
        model,
        extra_args,
        env: improve_env(global_config),
        env_allow: Some(IMPROVE_ENV_ALLOW.iter().map(|k| k.to_string()).collect()),
    }
}

/// Clé `improve_model` de `config.json` (modèle de la session
/// d'amélioration), validée comme `--model`.
fn configured_model() -> Option<String> {
    let path = crate::selfupdate::config_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let m = v.get("improve_model")?.as_str()?.trim().to_string();
    match super::commands::validate_model(&m) {
        Ok(()) => Some(m),
        Err(e) => {
            tracing::warn!("config.json : improve_model ignoré ({e})");
            None
        }
    }
}

/// La chaîne `contract` apparaît dans `bytes` comme littéral de chaîne
/// (entre `"`, `'` ou `` ` `` : le minifieur de Vite écrit des gabarits).
fn has_string_literal(bytes: &[u8], contract: &str) -> bool {
    let c = contract.as_bytes();
    if c.is_empty() || bytes.len() < c.len() + 2 {
        return false;
    }
    bytes.windows(c.len() + 2).any(|w| {
        let q = w[0];
        matches!(q, b'"' | b'\'' | b'`') && w[w.len() - 1] == q && &w[1..w.len() - 1] == c
    })
}

/// Fichier de contrat du build de l'interface (racine du build).
pub const UI_CONTRACT_FILE: &str = "contract.json";

/// La sortie de Vite dans `dir` porte l'empreinte `contract` (constante
/// `__CONTRACT__` inlinée dans les scripts) : l'interface a été construite
/// pour le contrat de cet exe.
pub fn ui_contract_matches(dir: &Path, contract: &str) -> bool {
    // `contract.json` (`{ contract, commit }`, écrit par le plugin de
    // `vite.config.ts`) d'abord ; sans lui (build plus ancien, illisible),
    // recherche du littéral dans les scripts.
    if let Some(found) = std::fs::read(dir.join(UI_CONTRACT_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("contract")?.as_str().map(str::to_string))
    {
        return found == contract;
    }
    fn walk(d: &Path, contract: &str, depth: u32) -> bool {
        if depth > 8 {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(d) else {
            return false;
        };
        for e in entries.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            if ft.is_dir() {
                if walk(&p, contract, depth + 1) {
                    return true;
                }
            } else if ft.is_file()
                && p.extension().is_some_and(|x| x == "js")
                && std::fs::read(&p).is_ok_and(|b| has_string_literal(&b, contract))
            {
                return true;
            }
        }
        false
    }
    walk(dir, contract, 0)
}

/// Clé de `contract.json` ajoutée par l'exe qui installe une version
/// d'interface : son `build_info::BUILD_COMMIT`. Écrite par le cœur en
/// cours ([`install_for_exe`]), jamais par le build de Vite (code que la
/// session d'amélioration peut modifier).
pub const UI_EXE_KEY: &str = "exe";

/// Clé de `contract.json` posée avec [`UI_EXE_KEY`] quand une « relance
/// requise » attend : le commit de l'exe qui va remplacer l'exe en cours.
/// La version a été construite sur un `main` qui contient ce commit (il y
/// a été fusionné avant le début du cycle) : le nouvel exe peut la servir.
pub const UI_NEXT_EXE_KEY: &str = "next_exe";

fn read_contract_key(dir: &Path, key: &str) -> Option<String> {
    std::fs::read(dir.join(UI_CONTRACT_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get(key)?.as_str().map(str::to_string))
}

/// Commit d'exe inscrit dans `contract.json` de `dir` (clé [`UI_EXE_KEY`]).
pub fn ui_exe_commit(dir: &Path) -> Option<String> {
    read_contract_key(dir, UI_EXE_KEY)
}

/// Inscrit `commit` (clé [`UI_EXE_KEY`]) et `next` (clé
/// [`UI_NEXT_EXE_KEY`], retirée si `None`) dans `contract.json` de `dir`,
/// en gardant les autres clés ; fichier absent ou illisible : remplacé par
/// `{ "exe": commit }` (la vérification du contrat retombe alors sur les
/// scripts). Un `contract.json` qui est un lien est refusé (jamais suivi) ;
/// l'écriture passe par un fichier voisin renommé, qui remplace l'entrée
/// du dossier sans toucher un éventuel fichier lié en dur.
pub fn stamp_ui_exe(dir: &Path, commit: &str, next: Option<&str>) -> std::io::Result<()> {
    let path = dir.join(UI_CONTRACT_FILE);
    let is_link = |p: &Path| {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink() || reparse_point(&m))
    };
    if is_link(dir) || is_link(&path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("lien refusé : {}", path.display()),
        ));
    }
    let mut v = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    v[UI_EXE_KEY] = serde_json::Value::String(commit.to_string());
    if let Some(obj) = v.as_object_mut() {
        match next {
            Some(n) => {
                obj.insert(UI_NEXT_EXE_KEY.into(), n.into());
            }
            None => {
                obj.remove(UI_NEXT_EXE_KEY);
            }
        }
    }
    let mut bytes = serde_json::to_vec(&v).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    crate::ui::store::write_atomic(&path, &bytes)
}

/// Point d'analyse Windows (jonction, lien) ; toujours faux ailleurs.
fn reparse_point(m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = m;
        false
    }
}

/// Installe le build `dir` comme version `hash` construite par l'exe de
/// commit `commit` (et servable par l'exe `next` qui attend une relance) :
/// commits inscrits dans `contract.json` de `<hash>.tmp`, une fois le build
/// copié (ou contrôlé sur place) et avant le manifeste (couverts par ses
/// empreintes), sous le verrou de build. N'active pas.
pub fn install_for_exe(
    ui: &UiHost,
    hash: &str,
    dir: &Path,
    commit: &str,
    next: Option<&str>,
) -> Result<PathBuf, CoreError> {
    let _lock = ui.build_lock(hash)?;
    let tmp = ui
        .root()
        .join(format!("{hash}{}", crate::ui::store::TMP_SUFFIX));
    ui.install_with(hash, dir, &mut |stage| {
        if stage == crate::ui::store::InstallStage::Copied {
            stamp_ui_exe(&tmp, commit, next).map_err(|e| {
                std::io::Error::new(
                    e.kind(),
                    format!("contract.json de l'interface {hash} : {e}"),
                )
            })?;
        }
        Ok(())
    })
}

/// Raison de ne pas servir au démarrage la version de `dir` à l'exe de
/// contrat `contract` et de commit `exe` ; `None` si elle est servable.
pub fn ui_incompatibility(dir: &Path, contract: &str, exe: &str) -> Option<String> {
    if !ui_contract_matches(dir, contract) {
        return Some(format!(
            "construite pour un autre contrat que celui de l'exe ({contract})"
        ));
    }
    let next = read_contract_key(dir, UI_NEXT_EXE_KEY);
    match ui_exe_commit(dir) {
        None => Some(format!(
            "sans commit d'exe dans {UI_CONTRACT_FILE} (construite avant la règle de \
             démarrage), exe en cours {exe}"
        )),
        Some(c)
            if !corebuild::same_commit(&c, exe)
                && !next
                    .as_deref()
                    .is_some_and(|n| corebuild::same_commit(n, exe)) =>
        {
            Some(format!(
                "construite par l'exe {c}, pas par l'exe en cours ({exe})"
            ))
        }
        Some(_) => None,
    }
}

/// Démarrage (spec, règle de démarrage) : les versions d'interface qui
/// n'ont pas été construites pour cet exe (contrat différent, ou commit
/// d'exe absent ou autre : exe réinstallé, ou recompilé après une
/// « relance requise ») appelleraient des commandes absentes ou changées,
/// ou masqueraient les nouveautés de l'interface embarquée. Elles sont
/// retirées des activations, sans être marquées fautives : l'active (pour
/// la plus récente servable, sinon l'interface embarquée) comme les
/// anciennes, qu'un retour arrière ou le watchdog ne doit jamais servir.
/// Le pointeur (`active`, `previous`) est recalculé. À appeler avant
/// `install_assets`. Renvoie les versions retirées (l'active d'abord, puis
/// de la plus récente à la plus ancienne).
pub fn leave_incompatible_ui(ui: &UiHost, contract: &str, exe: &str) -> Vec<String> {
    let store = ui.store();
    let mut state = store.read_state();
    let pointer = store.read_pointer();
    let mut candidates: Vec<String> = pointer.active.iter().cloned().collect();
    candidates.extend(
        state
            .activations
            .iter()
            .rev()
            .filter(|h| Some(*h) != pointer.active.as_ref())
            .cloned(),
    );
    let mut left = Vec::new();
    for h in candidates {
        if let Some(why) = ui_incompatibility(&store.version_dir(&h), contract, exe) {
            tracing::warn!("interface {h} {why} : non servie, retirée des activations");
            left.push(h);
        }
    }
    if left.is_empty() {
        return left;
    }
    state.activations.retain(|h| !left.contains(h));
    let active = match &pointer.active {
        Some(h) if left.contains(h) => store.previous_of(&state, None),
        other => other.clone(),
    };
    let previous = store.previous_of(&state, active.as_deref());
    let written = store.write_state(&state).and_then(|()| {
        store.write_pointer(&crate::ui::store::Pointer {
            active: active.clone(),
            previous,
        })
    });
    if let Err(e) = written {
        tracing::warn!("versions d'interface étrangères non retirées : {e}");
    }
    left
}

/// Identité de l'exe sur disque (taille, date d'écriture), relevée au
/// lancement et comparée avant un cycle `/ameliorer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExeStamp {
    pub path: PathBuf,
    pub len: u64,
    pub modified: Option<std::time::SystemTime>,
}

impl ExeStamp {
    pub fn of(path: &Path) -> Option<ExeStamp> {
        let m = std::fs::metadata(path).ok()?;
        Some(ExeStamp {
            path: path.to_path_buf(),
            len: m.len(),
            modified: m.modified().ok(),
        })
    }

    /// Le fichier n'est plus celui relevé (remplacé, ou absent) : raison
    /// lisible, sinon `None`.
    pub fn replaced(&self) -> Option<String> {
        // Erreur de lecture transitoire (antivirus, indexeur) : un essai de
        // plus avant de conclure.
        let now = ExeStamp::of(&self.path).or_else(|| {
            std::thread::sleep(Duration::from_millis(100));
            ExeStamp::of(&self.path)
        });
        let why = match now {
            None => "introuvable",
            Some(now) if now != *self => "remplacé (nouvelle installation)",
            Some(_) => return None,
        };
        Some(format!(
            "l'exe {} a été {why} depuis le lancement de l'app (exe en cours : {}) ; \
             relancez Orchestrator puis refaites /ameliorer",
            self.path.display(),
            crate::build_info::BUILD_COMMIT
        ))
    }
}

static RUNNING_EXE: std::sync::OnceLock<Option<ExeStamp>> = std::sync::OnceLock::new();

/// Démarrage : relève l'identité de l'exe en cours (avant toute autre
/// chose ; une installation peut le remplacer pendant que l'app tourne).
/// Pas en debug (`tauri dev`, `cargo run`) : l'exe de `target\debug` est
/// réécrit à chaque compilation, ce qui bloquerait `/ameliorer`.
pub fn record_running_exe() {
    RUNNING_EXE.get_or_init(|| {
        if cfg!(debug_assertions) {
            return None;
        }
        std::env::current_exe().ok().and_then(|p| ExeStamp::of(&p))
    });
}

/// `/ameliorer` impossible pour cet exe : commit de compilation inconnu
/// (exe compilé hors dépôt git) ; ses interfaces ne seraient servies par
/// aucun exe au lancement suivant (règle de démarrage).
pub fn improve_refused_for_commit(commit: &str) -> Option<String> {
    (!corebuild::valid_commit(commit)).then(|| {
        format!(
            "exe compilé sans commit connu ({commit}) : ses interfaces ne seraient pas \
             servies au lancement suivant ; recompilez l'exe depuis le dépôt git"
        )
    })
}

/// L'exe en cours a été remplacé sur disque depuis le lancement : raison.
/// Sans relevé (exe illisible au lancement) : `None`.
pub fn running_exe_replaced() -> Option<String> {
    RUNNING_EXE.get().and_then(Option::as_ref)?.replaced()
}

/// Supprime les verrous de build `<hash>.lock` laissés par un arrêt brutal
/// (aucun build ne tourne au démarrage) ; sans cela, `build_lock` du même
/// hash échouerait et le `.tmp` resterait protégé du nettoyage. Renvoie le
/// nombre de verrous supprimés.
pub fn clear_orphan_build_locks(root: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut n = 0;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(hash) = name.strip_suffix(crate::ui::store::LOCK_SUFFIX) else {
            continue;
        };
        if !crate::ui::store::valid_hash(hash) || !e.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if std::fs::remove_file(e.path()).is_ok() {
            tracing::warn!("verrou de build orphelin supprimé : {name}");
            n += 1;
        }
    }
    n
}

/// Cycle d'amélioration de l'app, géré par Tauri.
pub struct Improver {
    pub pipeline: Arc<Pipeline>,
    /// Un cycle (amélioration ou retour arrière) est lancé ou en cours.
    running: Arc<AtomicBool>,
    /// Conversation du cycle en cours (clé stable = `id` du cycle, reportée
    /// dans `ImproveStatus::session`).
    session: Arc<Mutex<Option<SessionKey>>>,
    /// Avis du démarrage (worktrees `auto/…` non fusionnés laissés par une
    /// session précédente, app fermée pendant un cycle par exemple) : émis
    /// en tête de la conversation du prochain cycle (`notice`
    /// [`IMPROVE_UNMERGED`]).
    startup_notice: Arc<Mutex<Option<Vec<String>>>>,
}

/// Code de la `notice` (niveau `warn`) qui ouvre la conversation du premier
/// cycle après un démarrage où des worktrees `auto/…` non fusionnés ont été
/// trouvés. `detail` : `{"branches": ["auto/…", …]}`.
pub const IMPROVE_UNMERGED: &str = "improve.unmerged_worktrees";

/// Code de la `notice` (niveau `warn`) émise quand un tour en reprise ne
/// trouve pas le transcript de la session (premier tour mort avant de
/// l'écrire) : le tour repart par `--session-id`, consigne redonnée.
pub const IMPROVE_RESUME_FALLBACK: &str = "improve.resume_fallback";

/// Remet `running` à faux à la fin de la tâche du cycle, même en panique.
struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Improver {
    fn try_begin(&self) -> Result<Running, CoreError> {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(CoreError::InvalidArgument(
                "une amélioration est déjà en cours".into(),
            ));
        }
        *self.session.lock().unwrap() = None;
        Ok(Running(self.running.clone()))
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

/// Transitions d'un cycle : événement global [`IMPROVE_EVENT`],
/// `SelfUpdate.current` et `restart_required` à jour.
fn status_sink<R: Runtime>(
    app: AppHandle<R>,
    session: Arc<Mutex<Option<SessionKey>>>,
) -> StatusSink {
    Arc::new(move |mut st: ImproveStatus| {
        if st.session.is_none() {
            st.session = session.lock().unwrap().clone();
        }
        publish(&app, st);
    })
}

fn publish<R: Runtime>(app: &AppHandle<R>, st: ImproveStatus) {
    let su = app.state::<SelfUpdate>();
    if st.step == ImproveStep::RestartRequired {
        *su.restart_required.lock().unwrap() = st.commit.clone();
        // J17 : compilation du cœur en arrière-plan.
        if let (Some(core), Some(commit)) = (app.try_state::<CoreUpdate>(), &st.commit) {
            core.0.request(commit);
        }
    }
    *su.current.lock().unwrap() = Some(st.clone());
    tracing::info!(id = %st.id, step = ?st.step, detail = ?st.detail, "amélioration");
    if let Err(e) = app.emit(IMPROVE_EVENT, &st) {
        tracing::warn!("{IMPROVE_EVENT} non émis : {e}");
    }
}

/// Toolchain npm réelle avec le verrou de build de l'interface.
pub struct LockingToolchain<R: Runtime> {
    pub inner: NpmToolchain,
    pub app: AppHandle<R>,
}

impl<R: Runtime> Toolchain for LockingToolchain<R> {
    fn preflight(&self) -> BoxFut<'_, Result<(), String>> {
        self.inner.preflight()
    }
    fn install_deps<'a>(&'a self, dir: &'a Path) -> BoxFut<'a, Result<(), String>> {
        self.inner.install_deps(dir)
    }
    fn test<'a>(&'a self, tree: &'a Path, rust: bool) -> BoxFut<'a, Result<(), String>> {
        self.inner.test(tree, rust)
    }
    fn build_ui<'a>(
        &'a self,
        worktree: &'a Path,
        hash: &'a str,
        out: &'a Path,
    ) -> BoxFut<'a, Result<(), String>> {
        Box::pin(async move {
            let _lock = self
                .app
                .state::<UiHost>()
                .build_lock(hash)
                .map_err(|e| format!("verrou de build de {hash} : {e}"))?;
            self.inner.build_ui(worktree, hash, out).await
        })
    }
    fn contract<'a>(&'a self, tree: &'a Path) -> BoxFut<'a, Result<String, String>> {
        self.inner.contract(tree)
    }
}

/// [`PipelineHost`] de l'app.
pub struct AppHost<R: Runtime> {
    pub app: AppHandle<R>,
    pub model: Option<String>,
    /// Conversation du cycle en cours (clé stable : l'`id` du cycle), posée
    /// par `improve_start` ; partagée avec [`Improver`].
    session: Arc<Mutex<Option<SessionKey>>>,
}

/// Attente maximale de l'arrêt effectif de la session dédiée.
pub const IMPROVE_STOP_WAIT: Duration = super::commands::IMPROVE_STOP_WAIT;

impl<R: Runtime> AppHost<R> {
    /// Attend l'issue de l'armement `arm_id` posé par `activate` : vrai
    /// seulement si le « prêt » de la nouvelle interface est arrivé. Ne
    /// déduit jamais « prêt » de l'absence d'attente (incident du
    /// 2026-12-10 : entre l'échéance et le retour arrière, plus rien n'était
    /// attendu alors que `hash` était encore actif → `ready=true`, fusion et
    /// envoi d'une version rejetée). Garde-fou : délai de base, prolongation
    /// de la page vivante, marge.
    async fn wait_ready(&self, arm_id: Option<u64>) -> bool {
        let Some(id) = arm_id else {
            return false;
        };
        let ui = self.app.state::<UiHost>();
        ui.wait_verdict(
            id,
            READY_TIMEOUT + crate::ui::READY_ATTACH_TIMEOUT + Duration::from_secs(5),
        )
        .await
    }

    /// Clé de la conversation du cycle en cours : celle posée par
    /// `improve_start` (avant le lancement du cycle) ou par `run_turn`.
    /// Jamais déduite de `SelfUpdate::current`, qui peut encore désigner un
    /// cycle précédent (retour arrière qui n'a rien publié).
    fn current_key(&self) -> Option<SessionKey> {
        self.session.lock().unwrap().clone()
    }
}

/// Reprise d'un tour (J16) : `--resume <id>` seulement si le transcript de
/// la session existe sous `projects` (`~/.claude/projects`) pour `cwd` ; un
/// premier tour mort avant d'écrire son transcript ferait échouer
/// `--resume`. Sans dossier des projets connu : reprise tentée.
pub fn can_resume(projects: Option<&Path>, cwd: &Path, id: &str) -> bool {
    match projects {
        Some(root) => crate::sessions::paths::transcript_exists(root, &display_path(cwd), id),
        None => true,
    }
}

/// Message d'un tour en reprise impossible (transcript absent) : la session
/// repart de zéro avec la même clé (`--session-id`) ; la consigne complète
/// du premier tour est redonnée avant `message`.
pub fn fresh_turn_message(first_prompt: &str, message: &str) -> String {
    format!(
        "{first_prompt}\n\n---\n\n(La session précédente s'est arrêtée avant d'enregistrer \
         son historique : la consigne ci-dessus est redonnée. Message suivant :)\n\n{message}"
    )
}

impl<R: Runtime> PipelineHost for AppHost<R> {
    /// Premier tour (J14), par [`PipelineHost::run_turn`].
    fn run_session<'a>(
        &'a self,
        request: &'a ImproveRequest,
        cwd: &'a Path,
        prompt: &'a str,
    ) -> BoxFut<'a, Result<(), CoreError>> {
        Box::pin(async move { self.run_turn(request, cwd, prompt, false).await.map(drop) })
    }

    /// Jalon J16 : un processus `claude.exe` par tour, dans la conversation
    /// du cycle (journal à clé stable `request.id`) : `--session-id
    /// <request.id>` au premier tour, `--resume <request.id>` ensuite, mêmes
    /// options d'isolement ([`improve_launch_options`]). Reprise demandée
    /// mais transcript absent : nouveau départ par `--session-id`, consigne
    /// redonnée, `notice` `improve.resume_fallback`. Jamais
    /// `NotImplemented`. Rend la main après l'arrêt effectif du processus
    /// (`AppState::run_improve_turn`) ; `Ok(TurnEnd::Interrupted)` après
    /// `interrupt_turn`.
    fn run_turn<'a>(
        &'a self,
        request: &'a ImproveRequest,
        cwd: &'a Path,
        message: &'a str,
        resume: bool,
    ) -> BoxFut<'a, Result<TurnEnd, CoreError>> {
        Box::pin(async move {
            let state = self.app.state::<AppState>();
            let key = SessionKey(request.id.clone());
            let exe =
                locate_claude().map_err(|tried| CoreError::ClaudeNotFound(tried.join(" ; ")))?;
            let global = empty_global_config()
                .map_err(|e| CoreError::Io(format!("configuration git de la session : {e}")))?;
            let conv = state.improve_conversation(&key, cwd);
            let changed = self.session.lock().unwrap().replace(key.clone()) != Some(key.clone());
            if changed {
                // L'onglet voit la conversation dès maintenant.
                let cur = self
                    .app
                    .state::<SelfUpdate>()
                    .current
                    .lock()
                    .unwrap()
                    .clone();
                if let Some(mut st) = cur.filter(|s| s.id == request.id) {
                    st.session = Some(key.clone());
                    publish(&self.app, st);
                }
            }
            let projects = crate::sessions::paths::projects_root();
            let mut message = std::borrow::Cow::Borrowed(message);
            let exists = can_resume(projects.as_deref(), cwd, &request.id);
            let resume = if !resume && projects.is_some() && exists {
                // Premier tour redemandé alors que la session a déjà un
                // transcript : `--session-id` serait refusé par le CLI.
                tracing::warn!(id = %request.id, "transcript présent : tour relancé par --resume");
                true
            } else if resume && !exists {
                tracing::warn!(id = %request.id, "transcript absent : tour relancé par --session-id");
                conv.notice(
                    NoticeLevel::Warn,
                    IMPROVE_RESUME_FALLBACK,
                    "historique de la session introuvable : nouvelle session, consigne redonnée",
                );
                message = std::borrow::Cow::Owned(fresh_turn_message(
                    &pipeline::build_prompt(cwd, request),
                    &message,
                ));
                false
            } else {
                resume
            };
            state
                .run_improve_turn(
                    &key,
                    &exe,
                    cwd,
                    &message,
                    resume,
                    improve_launch_options(self.model.clone(), &global),
                    SessionConfig::default(),
                    IMPROVE_SESSION_TIMEOUT,
                )
                .await
        })
    }

    fn interrupt_turn(&self) -> BoxFut<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let key = self.current_key().ok_or(CoreError::NotRunning)?;
            self.app
                .state::<AppState>()
                .interrupt_improve_turn(&key)
                .await
        })
    }

    fn note(&self, level: NoticeLevel, code: &str, message: &str) {
        note_into(
            &self.app.state::<AppState>(),
            &self.session,
            level,
            code,
            message,
        );
    }

    fn switch_ui<'a>(
        &'a self,
        hash: &'a str,
        dir: &'a Path,
    ) -> BoxFut<'a, Result<bool, CoreError>> {
        Box::pin(async move {
            // Le repos a pu cesser depuis `wait_idle` : on le redemande.
            self.app.state::<AppState>().wait_main_idle().await;
            if !ui_contract_matches(dir, crate::build_info::CONTRACT) {
                return Err(CoreError::InvalidArgument(format!(
                    "l'interface {hash} n'a pas l'empreinte du contrat de l'exe ({}) : \
                     relance requise, version non activée",
                    crate::build_info::CONTRACT
                )));
            }
            if let Some(why) = running_exe_replaced() {
                return Err(CoreError::InvalidArgument(why));
            }
            let ui = self.app.state::<UiHost>();
            // Commit de cet exe inscrit dans la version : au démarrage, seul
            // l'exe qui l'a construite la sert (spec, règle de démarrage).
            // « Relance requise » en attente : le prochain exe (compilé sur
            // un commit que contient la base de ce cycle) la servira aussi.
            let next = visible_restart_required(
                self.app
                    .state::<SelfUpdate>()
                    .restart_required
                    .lock()
                    .unwrap()
                    .clone(),
                crate::build_info::BUILD_COMMIT,
            );
            install_for_exe(
                &ui,
                hash,
                dir,
                crate::build_info::BUILD_COMMIT,
                next.as_deref(),
            )?;
            let arm_id = ui.activate(&self.app, hash)?;
            let ready = self.wait_ready(arm_id).await;
            let removed = ui.cleanup();
            tracing::info!(hash, ready, removed, "bascule d'interface");
            Ok(ready)
        })
    }

    fn rollback_ui(&self) -> BoxFut<'_, Result<(), CoreError>> {
        Box::pin(async move { self.app.state::<UiHost>().rollback(&self.app).map(drop) })
    }

    fn exe_replaced(&self) -> Option<String> {
        running_exe_replaced()
    }

    fn wait_idle(&self) -> BoxFut<'_, Result<(), CoreError>> {
        Box::pin(async move {
            self.app.state::<AppState>().wait_main_idle().await;
            Ok(())
        })
    }

    /// Arrêt effectif du processus du tour en cours (futur de `run_turn`
    /// abandonné : annulation) ; sans effet après un tour terminé, déjà
    /// arrêté par `run_turn`.
    fn session_stopped(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            if let Some(key) = self.current_key() {
                self.app.state::<AppState>().stop_improve_turn(&key).await;
            }
        })
    }
}

/// Dossier de l'exe (clone en release, décision 16) ; `None` en debug, sinon
/// le clone atterrirait dans `target\debug`.
fn install_dir() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        return None;
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

/// Démarrage (J16) : supprime les worktrees jetables des tests
/// (`<work>\.tests\*`) laissés par un arrêt de l'app pendant un cycle,
/// enregistrés ou non dans git. Aucun cycle ne tourne (appelé avant que le
/// clone soit déclaré prêt). La jonction `node_modules` est retirée d'abord
/// (jamais suivie). Renvoie le nombre de dossiers supprimés.
pub async fn clear_test_worktrees(clone: &Path, tests_root: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(tests_root) else {
        return 0;
    };
    let mut n = 0;
    for e in entries.flatten() {
        let p = e.path();
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let nm = p.join("node_modules");
        if is_junction(&nm) {
            if std::fs::remove_dir(&nm).is_err() {
                let _ = std::fs::remove_file(&nm);
            }
            if std::fs::symlink_metadata(&nm).is_ok() {
                tracing::warn!("jonction {} non retirée : dossier gardé", nm.display());
                continue;
            }
        }
        let p_s = p.to_string_lossy().into_owned();
        let _ = crate::selfupdate::git::git(clone, &["worktree", "remove", "--force", &p_s]).await;
        if p.exists() {
            let _ = std::fs::remove_dir_all(&p);
        }
        if p.exists() {
            tracing::warn!("worktree de tests {} non supprimé", p.display());
        } else {
            tracing::info!("worktree de tests resté supprimé : {}", p.display());
            n += 1;
        }
    }
    let _ = crate::selfupdate::git::git(clone, &["worktree", "prune"]).await;
    n
}

/// `p` est une jonction (point de montage Windows) ou un lien.
fn is_junction(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        std::fs::symlink_metadata(p)
            .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
    }
}

/// Démarrage (J16, décision « pas de reprise ») : branches des worktrees
/// `auto/…` du clone placés sous `work_root` et non fusionnées dans `main`
/// (cycle échoué, annulé, ou app fermée pendant un cycle). Gardés pour
/// inspection ; signalés par un avis.
pub async fn unmerged_worktrees(clone: &Path, work_root: &Path) -> Vec<String> {
    let Ok(list) = crate::selfupdate::git::git(clone, &["worktree", "list", "--porcelain"]).await
    else {
        return Vec::new();
    };
    let work = work_root.canonicalize().ok();
    let mut out = Vec::new();
    let mut path: Option<PathBuf> = None;
    for line in list.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
            continue;
        }
        let Some(b) = line.strip_prefix("branch refs/heads/") else {
            continue;
        };
        let under = path
            .as_ref()
            .and_then(|p| p.canonicalize().ok())
            .zip(work.as_ref())
            .is_some_and(|(p, w)| p.starts_with(w));
        if !b.starts_with(crate::selfupdate::BRANCH_PREFIX) || !under {
            continue;
        }
        let merged =
            crate::selfupdate::git::git_ok(clone, &["merge-base", "--is-ancestor", b, "main"])
                .await
                .unwrap_or(false);
        if !merged {
            out.push(b.to_string());
        }
    }
    out
}

/// Démarrage (`Builder::setup`) : cycle géré par Tauri, clone en tâche de
/// fond, puis nettoyage des worktrees fusionnés et, pour le propriétaire
/// (réglage `push` de `config.json`), vérification du droit d'écriture
/// avant d'activer l'envoi des branches `auto/…`.
pub fn setup<R: Runtime>(app: &AppHandle<R>) {
    let config = RepoConfig::load(install_dir().as_deref());
    let push_requested =
        crate::selfupdate::push::push_requested(crate::selfupdate::config_path().as_deref());
    tracing::info!(url = %config.url, dir = %config.dir.display(), commit = %config.commit, "clone de l'app");
    let session = Arc::new(Mutex::new(None));
    let host = Arc::new(AppHost {
        app: app.clone(),
        model: configured_model(),
        session: session.clone(),
    });
    let ui_root = app.state::<UiHost>().root().to_path_buf();
    let data = crate::selfupdate::data_dir().unwrap_or_else(std::env::temp_dir);
    let pipeline = Arc::new(
        Pipeline::new(config.clone(), host)
            .with_toolchain(Arc::new(LockingToolchain {
                inner: NpmToolchain::default(),
                app: app.clone(),
            }))
            .with_dirs(data.join("work"), ui_root),
    );
    let startup_notice: Arc<Mutex<Option<Vec<String>>>> = Arc::default();
    let core = core_updater(app, CorePaths::new(data.clone(), config.dir.clone()));
    app.manage(CoreUpdate(core.clone()));
    app.manage(Improver {
        pipeline: pipeline.clone(),
        running: Arc::default(),
        session,
        startup_notice: startup_notice.clone(),
    });

    let su = app.state::<SelfUpdate>();
    *su.repo.lock().unwrap() = RepoStatus::Cloning {
        path: config.dir.display().to_string(),
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Session dédiée interrompue par un arrêt brutal : `.git/config`
        // rendu inscriptible, verrou retiré (consigné au journal).
        crate::selfupdate::pipeline::recover_interrupted_session(&config.dir);
        let status = crate::selfupdate::ensure_clone(&config).await;
        match &status {
            RepoStatus::Disabled { reason } => {
                tracing::warn!("/ameliorer désactivé : {reason}")
            }
            s => tracing::info!("clone de l'app : {s:?}"),
        }
        let ready = matches!(status, RepoStatus::Ready { .. });
        if ready {
            // J16 : avant que `/ameliorer` soit permis (aucun cycle ne
            // tourne). Worktrees de tests laissés par un arrêt pendant un
            // cycle : supprimés. Worktrees `auto/…` non fusionnés (pas de
            // reprise) : signalés au journal et en tête de la conversation
            // du prochain cycle.
            let work = pipeline.work_root.clone();
            let n = clear_test_worktrees(&config.dir, &work.join(pipeline::TESTS_DIR)).await;
            if n > 0 {
                tracing::info!("{n} worktree(s) de tests resté(s) supprimé(s)");
            }
            let left = unmerged_worktrees(&config.dir, &work).await;
            if !left.is_empty() {
                tracing::warn!(
                    "amélioration(s) non fusionnée(s) gardée(s) pour inspection : {}",
                    left.join(", ")
                );
                *startup_notice.lock().unwrap() = Some(left);
            }
        }
        // J17 : compilation du cœur inachevée reprise, exe prêt retrouvé
        // (« relance requise » gardée d'une session à l'autre), mise à jour
        // appliquée oubliée. Avant que `/ameliorer` soit permis : aucun
        // cycle n'a pu poser `restart_required` entre-temps.
        let resumed = core.resume().await;
        settle_restart_required(&app.state::<SelfUpdate>().restart_required, resumed);
        *app.state::<SelfUpdate>().repo.lock().unwrap() = status;
        if ready {
            let n = pipeline.cleanup_merged().await;
            if n > 0 {
                tracing::info!("{n} worktree(s) d'amélioration fusionné(s) supprimé(s)");
            }
            // J17 : `main` renvoyé au démarrage (un envoi en panne à la
            // fusion n'est pas mis en attente) ; sans effet s'il est à jour.
            if matches!(
                pipeline.enable_push(push_requested).await,
                PushStatus::Enabled { .. }
            ) {
                pipeline.resend_main().await;
            }
        } else if push_requested {
            pipeline.set_push(PushStatus::Disabled {
                reason: "clone de l'app indisponible".into(),
            });
        }
    });
}

fn ui_info(
    ui: &UiHost,
    su: &SelfUpdate,
    improver: Option<&Improver>,
    core_update: CoreUpdateStatus,
    host: Option<HostState>,
) -> UiInfo {
    let active = ui.active();
    UiInfo {
        source: active.source,
        active_hash: active.hash,
        previous_hash: active.previous,
        build_commit: crate::build_info::BUILD_COMMIT.into(),
        contract: crate::build_info::CONTRACT.into(),
        restart_required: visible_restart_required(
            su.restart_required.lock().unwrap().clone(),
            crate::build_info::BUILD_COMMIT,
        ),
        repo: su.repo.lock().unwrap().clone(),
        improve: su.current.lock().unwrap().clone(),
        push: improver
            .map(|i| i.pipeline.push_status())
            .unwrap_or(PushStatus::Off),
        core_update,
        host,
    }
}

/// J17 : compilation du cœur et redémarrage, gérés par Tauri.
pub struct CoreUpdate(pub Arc<CoreUpdater>);

/// Démarrage : `restart_required` d'après `CoreUpdater::resume`. Un commit
/// qui attend une relance est remis ; sinon (rien à installer, ou mise à
/// jour appliquée : l'exe en cours est ce commit) il revient à `None`.
pub fn settle_restart_required(slot: &Mutex<Option<String>>, resumed: Option<String>) {
    *slot.lock().unwrap() = resumed;
}

/// `UiInfo::restart_required` : jamais le commit de l'exe en cours (mise à
/// jour déjà appliquée).
pub fn visible_restart_required(pending: Option<String>, current: &str) -> Option<String> {
    pending.filter(|c| !corebuild::same_commit(c, current))
}

/// État de l'hôte de sessions (`None` sans `AppState` ou en mode local).
fn host_state<R: Runtime>(app: &AppHandle<R>) -> Option<HostState> {
    app.try_state::<AppState>().and_then(|s| s.host_state())
}

/// État de la compilation du cœur (`Idle` si non géré).
fn core_status<R: Runtime>(app: &AppHandle<R>) -> CoreUpdateStatus {
    app.try_state::<CoreUpdate>()
        .map_or(CoreUpdateStatus::Idle, |c| c.0.status())
}

/// Hôte de redémarrage de l'app ([`CoreUpdater::set_host`]), relu à chaque
/// appel sur `AppState` : l'hôte de sessions branché (`AppState::remote`,
/// connecté) quand il y en a un, y compris après une reconnexion à un hôte
/// relancé ; sinon sessions dans l'app (repos lu sur `AppState`), aucun
/// hôte (donc repli) et pas de lanceur (`RunUpdate` refusé : état `Failed`
/// avec la raison). `identity` lit le `HelloAck` gardé en mémoire (appelé à
/// chaque `get_ui_info`).
struct AppRestartHost<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> AppRestartHost<R> {
    /// Hôte branché et connecté.
    fn remote(&self) -> Option<Arc<crate::api::remote::RemoteBackend>> {
        self.app.try_state::<AppState>()?.remote().filter(|r| {
            matches!(
                r.status(),
                crate::host::client::HostStatus::Connected { .. }
            )
        })
    }
}

impl<R: Runtime> RestartHost for AppRestartHost<R> {
    fn identity(&self) -> Option<HostIdentity> {
        self.remote().map(|r| {
            let info = r.host_info();
            HostIdentity {
                host_fp: info.host_fp,
                proto: info.proto,
            }
        })
    }

    fn all_idle(&self) -> BoxFut<'_, Result<bool, CoreError>> {
        Box::pin(async move {
            let state = self.app.state::<AppState>();
            // Sessions de l'app (repli local) et de l'hôte connecté (pipe
            // coupé : ses sessions sont mortes avec lui).
            let local = SessionBackend::all_idle(&*state).await?;
            match self.remote() {
                Some(r) if local => SessionBackend::all_idle(&r).await,
                _ => Ok(local),
            }
        })
    }

    fn hold_for_restart(&self, within: Duration) -> BoxFut<'_, Result<(), CoreError>> {
        Box::pin(async move {
            match self.remote() {
                Some(r) => SessionBackend::hold_for_restart(&r, within).await,
                None => Ok(()),
            }
        })
    }

    fn run_update(
        &self,
        update: crate::host::proto::RunUpdate,
    ) -> BoxFut<'_, Result<(), CoreError>> {
        Box::pin(async move {
            match self.remote() {
                Some(r) => r.run_update(update).await,
                None => Err(CoreError::Unsupported(
                    "hôte de sessions indisponible : pas de lanceur pour remplacer l'exe".into(),
                )),
            }
        })
    }
}

/// [`CoreUpdater`] de l'app : `tauri build` réel, hôte lu sur `AppState`
/// ([`AppRestartHost`]), fermeture de l'app après un `RunUpdate` accepté
/// (l'hôte attend la fin de ce processus pour remplacer l'exe).
fn core_updater<R: Runtime>(app: &AppHandle<R>, paths: CorePaths) -> Arc<CoreUpdater> {
    let core = Arc::new(CoreUpdater::new(paths, Arc::new(TauriBuilder::default())));
    core.set_host(Arc::new(AppRestartHost { app: app.clone() }));
    let handle = app.clone();
    // Cycle `/ameliorer` relu juste avant chaque installation (un cycle
    // lancé pendant l'attente du repos la reporte).
    let improving = app.clone();
    core.set_improve_running(Arc::new(move || {
        improving
            .try_state::<Improver>()
            .is_some_and(|i| i.is_running())
    }));
    core.set_on_installing(Arc::new(move || {
        let handle = handle.clone();
        tauri::async_runtime::spawn(async move {
            // Laisse partir la réponse de `restart_now`.
            tokio::time::sleep(Duration::from_millis(300)).await;
            tracing::info!("fermeture de l'app pour la mise à jour du cœur");
            handle.exit(0);
        });
    }));
    core
}

/// J17 : état des onglets rendu par un redémarrage pour mise à jour
/// (`--restored <id>` dans `args`, `restart.json` de moins de 15 min, effacé
/// à la lecture), pour `LaunchInfo::restored`. `None` au lancement normal.
/// À appeler une fois au lancement (étape F : `lib.rs`, avant
/// `AppState::with_launch`).
pub fn take_restored<I: IntoIterator<Item = String>>(args: I) -> Option<RestartState> {
    let id = corebuild::restored_arg(args)?;
    let data = crate::selfupdate::data_dir()?;
    let state = corebuild::take_restart(
        &data.join(corebuild::RESTART_FILE),
        &id,
        corebuild::now_ms(),
    );
    tracing::info!(
        id,
        restored = state.is_some(),
        "lancement après une mise à jour du cœur"
    );
    state
}

/// J17 : l'interface confie son état (onglets, saisies) avant un
/// redémarrage : écrit dans `%LOCALAPPDATA%\orchestrator\restart.json`
/// (au plus 1 Mo), rendu par `LaunchInfo::restored` au lancement suivant
/// ([`take_restored`]).
#[tauri::command(rename_all = "snake_case")]
pub fn prepare_restart(state: RestartState) -> Result<(), CoreError> {
    let data = crate::selfupdate::data_dir()
        .ok_or_else(|| CoreError::Io("dossier de données introuvable (LOCALAPPDATA)".into()))?;
    let id = corebuild::write_restart(
        &data.join(corebuild::RESTART_FILE),
        &state,
        corebuild::now_ms(),
    )?;
    tracing::info!(
        id,
        tabs = state.tabs.len(),
        "état de l'interface confié pour le redémarrage"
    );
    Ok(())
}

/// J17 : redémarrer sur l'exe compilé (`CoreUpdateStatus::Ready`).
/// Refusé pendant un cycle `/ameliorer` non terminé. Rattachement :
/// `HoldForRestart` puis `RunUpdate` à l'hôte, puis fermeture de l'app ;
/// repli : attente du repos (`WaitingIdle`), `force` permis après 10 min.
#[tauri::command(rename_all = "snake_case")]
pub async fn restart_now(app: AppHandle, force: bool) -> Result<CoreUpdateStatus, CoreError> {
    let core = app
        .try_state::<CoreUpdate>()
        .map(|c| c.0.clone())
        .ok_or_else(|| CoreError::InvalidArgument("mise à jour du cœur indisponible".into()))?;
    let running = app.try_state::<Improver>().is_some_and(|i| i.is_running());
    core.restart_now(force, running).await
}

/// J17 : relancer une compilation du cœur en échec (ou reprendre l'exe
/// prêt si l'échec venait du remplacement).
#[tauri::command(rename_all = "snake_case")]
pub async fn core_build_retry(app: AppHandle) -> Result<CoreUpdateStatus, CoreError> {
    let core = app
        .try_state::<CoreUpdate>()
        .map(|c| c.0.clone())
        .ok_or_else(|| CoreError::InvalidArgument("mise à jour du cœur indisponible".into()))?;
    core.retry()
}

/// Interface affichée, état du clone et de l'amélioration en cours.
#[tauri::command(rename_all = "snake_case")]
pub fn get_ui_info<R: Runtime>(
    app: AppHandle<R>,
    ui: State<'_, UiHost>,
    su: State<'_, SelfUpdate>,
) -> UiInfo {
    let improver = app.try_state::<Improver>();
    ui_info(
        &ui,
        &su,
        improver.as_deref(),
        core_status(&app),
        host_state(&app),
    )
}

/// Signal « prêt » de l'interface, après son montage et `attach_sessions`.
/// `hash` : `__UI_HASH__` de l'interface (`None` : embarquée). Renvoie vrai
/// si ce signal était attendu par le watchdog.
#[tauri::command(rename_all = "snake_case")]
pub fn ui_ready(ui: State<'_, UiHost>, hash: Option<String>) -> bool {
    // J17 : démarrage réussi après une mise à jour du cœur : l'ancien exe
    // gardé par le lanceur (`orchestrator.exe.old`) n'est plus utile.
    if let Some(exe) = install_dir().and_then(|_| std::env::current_exe().ok()) {
        if corebuild::remove_old_exe(&exe) {
            tracing::info!("ancien exe de la mise à jour du cœur supprimé");
        }
    }
    ui.ready(hash.as_deref())
}

/// Lance le cycle `run` (amélioration ou retour arrière) en tâche de fond ;
/// à la fin, worktrees fusionnés nettoyés.
fn spawn_cycle<R, F>(app: AppHandle<R>, guard: Running, run: F)
where
    R: Runtime,
    F: std::future::Future<Output = Result<ImproveOutcome, CoreError>> + Send + 'static,
{
    tauri::async_runtime::spawn(async move {
        let out = run.await;
        match &out {
            Ok(o) => tracing::info!("fin du cycle : {o:?}"),
            Err(e) => tracing::warn!("cycle refusé : {e}"),
        }
        drop(guard);
        let pipeline = app.state::<Improver>().pipeline.clone();
        pipeline.cleanup_merged().await;
    });
}

/// Lance une amélioration (`/ameliorer <request>`) ; l'avancement arrive par
/// l'événement global `improve_status` (`IMPROVE_EVENT`).
#[tauri::command(rename_all = "snake_case")]
pub async fn improve_start(
    app: AppHandle,
    su: State<'_, SelfUpdate>,
    improver: State<'_, Improver>,
    state: State<'_, AppState>,
    request: String,
) -> Result<ImproveStatus, CoreError> {
    match &*su.repo.lock().unwrap() {
        RepoStatus::Ready { .. } => {}
        RepoStatus::Disabled { reason } => {
            return Err(CoreError::InvalidArgument(format!(
                "/ameliorer désactivé : {reason}"
            )))
        }
        RepoStatus::Cloning { .. } | RepoStatus::Unknown => {
            return Err(CoreError::InvalidArgument(
                "clone de l'app en cours de préparation".into(),
            ))
        }
    }
    // Exe réinstallé pendant que l'app tourne : un cycle construirait pour
    // l'ancien exe (interface non servie au prochain lancement, `main` du
    // clone divergent). Refus avec la raison, affichée dans l'onglet.
    if let Some(why) =
        improve_refused_for_commit(crate::build_info::BUILD_COMMIT).or_else(running_exe_replaced)
    {
        return Err(CoreError::InvalidArgument(format!(
            "/ameliorer refusé : {why}"
        )));
    }
    let req = improver.pipeline.request(&request)?;
    let guard = improver.try_begin()?;
    // J16 : la conversation du cycle existe dès le départ (clé stable =
    // `id` du cycle), avant le lancement de la tâche du cycle : l'onglet
    // s'ouvre sur elle, les lignes d'état (`note`) y vont avant le premier
    // tour.
    let key = SessionKey(req.id.clone());
    let notice = improver.startup_notice.lock().unwrap().take();
    begin_conversation(
        &state,
        &improver.session,
        &key,
        &improver.pipeline.worktree_path(&req.branch),
        notice,
    );
    let status = ImproveStatus {
        id: req.id.clone(),
        branch: req.branch.clone(),
        request: req.text.clone(),
        step: ImproveStep::Preparing,
        session: Some(key),
        commit: None,
        detail: None,
        push: None,
        t: pipeline::now_ms(),
        attempt: 0,
        max_attempts: MAX_AUTO_ATTEMPTS,
        turn: 0,
        waiting: None,
    };
    *su.current.lock().unwrap() = Some(status.clone());
    let pipeline = improver.pipeline.clone();
    let sink = status_sink(app.clone(), improver.session.clone());
    spawn_cycle(app, guard, async move { pipeline.run(req, sink).await });
    Ok(status)
}

/// Annule l'amélioration `id` en cours.
#[tauri::command(rename_all = "snake_case")]
pub async fn improve_cancel(improver: State<'_, Improver>, id: String) -> Result<(), CoreError> {
    improver.pipeline.cancel(&id).await
}

/// Jalon J16 : message de l'utilisateur à la session de l'amélioration `id`
/// (onglet d'amélioration), par `Pipeline::send` (mis en file pendant un
/// tour, nouveau tour sinon).
#[tauri::command(rename_all = "snake_case")]
pub async fn improve_send(
    improver: State<'_, Improver>,
    id: String,
    text: String,
) -> Result<(), CoreError> {
    let text = super::pasted::materialize(&text, &super::pasted::paste_dir())?;
    improver.pipeline.send(&id, &text).await
}

/// Jalon J16 : « Valider » : contrôles et tests relancés pour l'amélioration
/// `id` en attente de l'utilisateur (`Pipeline::validate`).
#[tauri::command(rename_all = "snake_case")]
pub async fn improve_validate(improver: State<'_, Improver>, id: String) -> Result<(), CoreError> {
    improver.pipeline.validate(&id).await
}

/// Jalon J16 : interrompt le tour en cours de la session de l'amélioration
/// `id` (Échap), par `Pipeline::interrupt` (puis
/// `PipelineHost::interrupt_turn`).
#[tauri::command(rename_all = "snake_case")]
pub async fn improve_interrupt(improver: State<'_, Improver>, id: String) -> Result<(), CoreError> {
    improver.pipeline.interrupt(&id).await
}

/// Jalon J16 : l'onglet de l'amélioration `id`, terminée, est fermé : le
/// cœur libère le journal de sa conversation (plus rendu par
/// `attach_sessions`). Refusé tant que ce cycle tourne (annuler d'abord :
/// `improve_cancel`) ; sans effet si la conversation est déjà libérée.
#[tauri::command(rename_all = "snake_case")]
pub async fn improve_dismiss(
    improver: State<'_, Improver>,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), CoreError> {
    let active = improver.session.lock().unwrap().clone();
    dismiss_allowed(improver.is_running(), active.as_ref(), &id)?;
    let freed = state.dismiss_improve(&SessionKey(id.clone())).await;
    tracing::info!(id, freed, "conversation d'amélioration libérée");
    Ok(())
}

/// `improve_dismiss` permis ? Comparaison à la conversation du cycle actif
/// (`Improver::session`, posée par `improve_start` avant toute
/// conversation), pas à `SelfUpdate::current` (qui peut manquer ou désigner
/// un autre cycle). Un cycle qui tourne sans conversation connue (retour
/// arrière, ou instant entre le début du cycle et la pose de la clé) :
/// refus par prudence.
pub fn dismiss_allowed(
    running: bool,
    active: Option<&SessionKey>,
    id: &str,
) -> Result<(), CoreError> {
    if running && active.is_none_or(|k| k.0 == id) {
        return Err(CoreError::InvalidArgument(
            "amélioration en cours : l'annuler avant de fermer son onglet".into(),
        ));
    }
    Ok(())
}

/// Ouvre la conversation du cycle `key` et en fait la conversation active
/// (`slot` : `Improver::session`, remis à `None` par `try_begin`) ; avis du
/// démarrage (`branches` non fusionnées) en tête.
pub fn begin_conversation(
    state: &AppState,
    slot: &Mutex<Option<SessionKey>>,
    key: &SessionKey,
    cwd: &Path,
    branches: Option<Vec<String>>,
) {
    let conv = state.improve_conversation(key, cwd);
    *slot.lock().unwrap() = Some(key.clone());
    if let Some(branches) = branches {
        conv.notice_with(
            NoticeLevel::Warn,
            IMPROVE_UNMERGED,
            &format!(
                "amélioration(s) précédente(s) non fusionnée(s), gardée(s) pour inspection \
                 (pas de reprise) : {}",
                branches.join(", ")
            ),
            Some(serde_json::json!({ "branches": branches })),
        );
    }
}

/// `PipelineHost::note` : ligne d'état dans la conversation active
/// (`slot`), seulement ; aucune conversation active (retour arrière) :
/// journal de l'app seul. Jamais dans le fil d'un cycle précédent.
pub fn note_into(
    state: &AppState,
    slot: &Mutex<Option<SessionKey>>,
    level: NoticeLevel,
    code: &str,
    message: &str,
) -> bool {
    tracing::info!(?level, code, "amélioration : {message}");
    let key = slot.lock().unwrap().clone();
    key.is_some_and(|k| state.improve_note(&k, level, code, message))
}

/// Revient à la version précédente de l'interface, puis, si une version
/// disque était active, lance son `git revert` par le cycle d'amélioration
/// (en tâche de fond, avancement par `IMPROVE_EVENT`).
#[tauri::command(rename_all = "snake_case")]
pub fn ui_rollback(
    app: AppHandle,
    ui: State<'_, UiHost>,
    su: State<'_, SelfUpdate>,
    improver: State<'_, Improver>,
) -> Result<UiInfo, CoreError> {
    if improver.is_running() {
        return Err(CoreError::InvalidArgument(
            "une amélioration est en cours : retour arrière impossible maintenant".into(),
        ));
    }
    let before = ui.active();
    let core_update = core_status(&app);
    let host = host_state(&app);
    ui.rollback(&app)?;
    let left = match (before.source, before.hash) {
        (UiSource::Disk, Some(h)) => Some(h),
        _ => None,
    };
    let ready = matches!(*su.repo.lock().unwrap(), RepoStatus::Ready { .. });
    if let (Some(commit), true) = (left, ready) {
        if let Ok(guard) = improver.try_begin() {
            let pipeline = improver.pipeline.clone();
            let sink = status_sink(app.clone(), improver.session.clone());
            let app2 = app.clone();
            spawn_cycle(app, guard, async move {
                match pipeline.revert(&commit, sink).await {
                    Err(e) => {
                        // Version absente du main du clone (installée à la
                        // main, ou jamais fusionnée) : l'interface est
                        // revenue en arrière, rien à annuler dans git.
                        publish(
                            &app2,
                            ImproveStatus {
                                id: uuid::Uuid::new_v4().to_string(),
                                branch: String::new(),
                                request: format!("revenir avant {commit}"),
                                step: ImproveStep::RolledBack,
                                session: None,
                                commit: None,
                                push: None,
                                detail: Some(format!(
                                    "interface précédente réactivée ; pas de git revert : {e}"
                                )),
                                t: pipeline::now_ms(),
                                attempt: 0,
                                max_attempts: MAX_AUTO_ATTEMPTS,
                                turn: 0,
                                waiting: None,
                            },
                        );
                        Err(e)
                    }
                    ok => ok,
                }
            });
        }
    }
    Ok(ui_info(&ui, &su, Some(&improver), core_update, host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn improve_options_refuse_git_tools_and_isolate_git() {
        let g = std::path::Path::new("vide.gitconfig");
        let o = improve_launch_options(Some("haiku".into()), g);
        assert_eq!(o.extra_args[0], "--disallowedTools");
        for t in [
            "Bash(git push:*)",
            "Bash(git push*)",
            "Bash(git -C * push*)",
            "Bash(git --* push*)",
            "Bash(git -c*)",
            "Bash(*git.exe*)",
            "Bash(git credential*)",
            "Bash(*credential-manager*)",
            "Bash(git --config-env*)",
            "Bash(*GIT_CONFIG_PARAMETERS*)",
            "Bash(*GIT_ALLOW_PROTOCOL*)",
            "Bash(git remote:*)",
            "Bash(git config:*)",
            "Bash(git submodule:*)",
            "Bash(git worktree:*)",
            "Bash(git update-ref:*)",
            "Bash(git branch -f:*)",
            "Bash(gh:*)",
            "Bash(ssh:*)",
            "Bash(curl:*)",
        ] {
            assert!(o.extra_args.iter().any(|a| a == t), "{t}");
        }
        // La forme large, qui refusait `git commit -m "…push…"`, a disparu.
        assert!(!o.extra_args.iter().any(|a| a == "Bash(git * push*)"));
        // Liste blanche : système et authentification de l'API, rien d'autre.
        let allow = o.env_allow.as_deref().expect("liste blanche");
        use crate::process::spawn::env_allowed;
        for ok in [
            "PATH",
            "Path",
            "SystemRoot",
            "USERPROFILE",
            "ProgramFiles(x86)",
            "PROCESSOR_ARCHITECTURE",
            "ANTHROPIC_API_KEY",
            "TEMP",
        ] {
            assert!(env_allowed(ok, allow), "{ok}");
        }
        for no in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GIT_SSH",
            "GIT_SSH_COMMAND",
            "SSH_AUTH_SOCK",
            "GIT_CONFIG_PARAMETERS",
            "GIT_ASKPASS",
            "AWS_SECRET_ACCESS_KEY",
            "CLAUDE_CODE_MESSAGING_TOKEN",
            "OSX",
        ] {
            assert!(!env_allowed(no, allow), "{no}");
        }
        let env: std::collections::HashMap<_, _> = o.env.iter().cloned().collect();
        assert_eq!(env["GIT_SSH_COMMAND"], "false");
        assert_eq!(env["GIT_TERMINAL_PROMPT"], "0");
        assert_eq!(env["GIT_CONFIG_NOSYSTEM"], "1");
        assert_eq!(env["GIT_CONFIG_GLOBAL"], "vide.gitconfig");
        assert_eq!(env["GCM_INTERACTIVE"], "never");
        assert_eq!(env["GIT_ASKPASS"], "");
        assert_eq!(env["SSH_ASKPASS"], "");
        let n: usize = env["GIT_CONFIG_COUNT"].parse().unwrap();
        let pairs: Vec<(String, String)> = (0..n)
            .map(|i| {
                (
                    env[&format!("GIT_CONFIG_KEY_{i}")].clone(),
                    env[&format!("GIT_CONFIG_VALUE_{i}")].clone(),
                )
            })
            .collect();
        let has = |k: &str, v: &str| pairs.iter().any(|(a, b)| a == k && b == v);
        assert!(has("core.hooksPath", "NUL"));
        assert!(has("protocol.ext.allow", "never"));
        assert!(has("protocol.allow", "never"));
        for p in ["https://", "http://", "ssh://", "git@", "git://", "file://"] {
            assert!(has("url.no-push://.pushInsteadOf", p), "{p}");
        }
        // Les options passent la validation du lancement.
        let o = improve_launch_options(Some("haiku".into()), g);
        crate::process::spawn::validate_launch_options(&o).unwrap();
    }

    #[test]
    fn contract_is_found_in_built_scripts_only() {
        let d = std::env::temp_dir().join(format!("orch-contract-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("assets")).unwrap();
        std::fs::write(d.join("index.html"), "\"0123456789abcdef\"").unwrap();
        assert!(!ui_contract_matches(&d, "0123456789abcdef"));
        // Sortie réelle de Vite 7 (gabarit) : Ze=`<empreinte>`.
        std::fs::write(
            d.join("assets/index-x.js"),
            "Xe=`4e111e3`,Ze=`0123456789abcdef`,",
        )
        .unwrap();
        assert!(ui_contract_matches(&d, "0123456789abcdef"));
        std::fs::write(d.join("assets/index-x.js"), "const c=\"0123456789abcdef\";").unwrap();
        assert!(ui_contract_matches(&d, "0123456789abcdef"));
        // Préfixe d'une autre chaîne : pas un littéral entier.
        std::fs::write(d.join("assets/index-x.js"), "c=`0123456789abcdef0`").unwrap();
        assert!(!ui_contract_matches(&d, "0123456789abcdef"));
        std::fs::write(d.join("assets/index-x.js"), "c=\"0123456789abcdef`").unwrap();
        assert!(!ui_contract_matches(&d, "0123456789abcdef"));
        assert!(!ui_contract_matches(&d, "fedcba9876543210"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Commit d'exe des tests (abrégé, comme `BUILD_COMMIT`).
    const EXE: &str = "e0e0e0e";

    /// Build Vite simulé : `index.html`, script portant l'empreinte du
    /// contrat, `contract.json` `{ contract, commit }` du plugin.
    fn fake_build(root: &Path, name: &str, contract: &str) -> PathBuf {
        let b = root.join("builds").join(name);
        let _ = std::fs::remove_dir_all(&b);
        std::fs::create_dir_all(b.join("assets")).unwrap();
        std::fs::write(b.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(b.join("assets/i.js"), format!("Ze=`{contract}`")).unwrap();
        let json = serde_json::json!({ "contract": contract, "commit": name });
        std::fs::write(b.join(UI_CONTRACT_FILE), format!("{json}\n")).unwrap();
        b
    }

    fn tmp_root(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("orch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn active_ui_of_another_contract_is_left_at_startup() {
        let d = tmp_root("leave");
        let ui = UiHost::new(d.join("ui"));
        install_for_exe(
            &ui,
            "aaaaaaa",
            &fake_build(&d, "a", "1111111111111111"),
            EXE,
            None,
        )
        .unwrap();
        ui.switch_to("aaaaaaa").unwrap();
        install_for_exe(
            &ui,
            "bbbbbbb",
            &fake_build(&d, "b", "2222222222222222"),
            EXE,
            None,
        )
        .unwrap();
        ui.switch_to("bbbbbbb").unwrap();
        // Contrat de l'exe = celui de « aaaaaaa » : « bbbbbbb » est quittée.
        let fresh = UiHost::new(d.join("ui"));
        assert_eq!(
            leave_incompatible_ui(&fresh, "1111111111111111", EXE),
            vec!["bbbbbbb".to_string()]
        );
        assert_eq!(
            fresh.store().read_pointer().active.as_deref(),
            Some("aaaaaaa")
        );
        assert!(fresh.store().read_state().bad.is_empty(), "pas fautive");
        // Aucun compatible : interface embarquée.
        assert_eq!(
            leave_incompatible_ui(&fresh, "3333333333333333", EXE),
            vec!["aaaaaaa".to_string()]
        );
        assert_eq!(fresh.store().read_pointer().active, None);
        assert!(leave_incompatible_ui(&fresh, "3333333333333333", EXE).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Règle de démarrage : une version de même contrat mais construite par
    /// un autre exe (ou avant la règle, sans commit d'exe : cas `c1ca89b`)
    /// n'est pas servie ; celle de l'exe en cours l'est (redémarrage du
    /// même exe), commit abrégé ou complet.
    #[test]
    fn active_ui_built_by_another_exe_is_left_at_startup() {
        const C: &str = "1111111111111111";
        let d = tmp_root("leave-exe");
        let ui = UiHost::new(d.join("ui"));
        // Avant la règle : `install` seul, pas de clé `exe`.
        ui.install("0000aaa", &fake_build(&d, "old", C)).unwrap();
        ui.switch_to("0000aaa").unwrap();
        install_for_exe(&ui, "1111aaa", &fake_build(&d, "x", C), EXE, None).unwrap();
        ui.switch_to("1111aaa").unwrap();
        install_for_exe(&ui, "2222aaa", &fake_build(&d, "y", C), "f1f1f1f", None).unwrap();
        ui.switch_to("2222aaa").unwrap();

        // Exe neuf (autre commit, même contrat) : tout est quitté.
        let fresh = UiHost::new(d.join("ui"));
        let left = leave_incompatible_ui(&fresh, C, "abcdef0123");
        assert_eq!(left, ["2222aaa", "1111aaa", "0000aaa"]);
        assert_eq!(fresh.store().read_pointer().active, None, "embarquée");
        assert!(fresh.store().read_state().bad.is_empty(), "pas fautive");
        assert_eq!(fresh.load().source, UiSource::Embedded);

        // Exe `EXE` (commit complet) : sa version est gardée, celle d'après
        // (autre exe) quittée.
        let d2 = tmp_root("leave-exe2");
        let ui = UiHost::new(d2.join("ui"));
        install_for_exe(&ui, "1111aaa", &fake_build(&d2, "x", C), EXE, None).unwrap();
        ui.switch_to("1111aaa").unwrap();
        install_for_exe(&ui, "2222aaa", &fake_build(&d2, "y", C), "f1f1f1f", None).unwrap();
        ui.switch_to("2222aaa").unwrap();
        let fresh = UiHost::new(d2.join("ui"));
        let full = format!("{EXE}0123456789abcdef0123456789abcdef0");
        assert_eq!(leave_incompatible_ui(&fresh, C, &full), ["2222aaa"]);
        assert_eq!(
            fresh.store().read_pointer().active.as_deref(),
            Some("1111aaa")
        );
        let served = fresh.load();
        assert_eq!(
            (served.source, served.hash.as_deref()),
            (UiSource::Disk, Some("1111aaa"))
        );
        // Redémarrage du même exe : rien n'est quitté.
        assert!(leave_incompatible_ui(&UiHost::new(d2.join("ui")), C, EXE).is_empty());
        // `unknown` (exe hors dépôt git) ne correspond à rien.
        assert_eq!(
            leave_incompatible_ui(&UiHost::new(d2.join("ui")), C, "unknown"),
            ["1111aaa"]
        );
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&d2);
    }

    /// Version construite par l'exe `EXE` pendant qu'une relance vers
    /// `f1f1f1f` attendait : servie par `f1f1f1f` après le redémarrage
    /// (sa base contient ce commit), et toujours par `EXE` ; pas par un
    /// troisième exe.
    #[test]
    fn ui_built_while_restart_pending_is_kept_by_next_exe() {
        const C: &str = "1111111111111111";
        let d = tmp_root("leave-next");
        let ui = UiHost::new(d.join("ui"));
        install_for_exe(
            &ui,
            "1111aaa",
            &fake_build(&d, "x", C),
            EXE,
            Some("f1f1f1f"),
        )
        .unwrap();
        ui.switch_to("1111aaa").unwrap();
        let dir = ui.store().version_dir("1111aaa");
        assert_eq!(ui_incompatibility(&dir, C, EXE), None);
        assert!(leave_incompatible_ui(&UiHost::new(d.join("ui")), C, "f1f1f1f").is_empty());
        assert_eq!(
            leave_incompatible_ui(&UiHost::new(d.join("ui")), C, "abcdef0"),
            ["1111aaa"]
        );
        // Réinstallée sans relance en attente : la clé disparaît.
        let b = fake_build(&d, "y", C);
        stamp_ui_exe(&b, EXE, Some("f1f1f1f")).unwrap();
        stamp_ui_exe(&b, EXE, None).unwrap();
        assert!(ui_incompatibility(&b, C, "f1f1f1f").is_some());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Relecture B1 : V1 (exe A) sous V2 (exe A, relance vers X). X
    /// démarre : V2 reste active, V1 est retirée des activations ; un retour
    /// arrière (ou le watchdog) depuis V2 mène à l'embarquée, jamais à V1.
    #[test]
    fn foreign_versions_below_a_kept_one_are_purged() {
        const C: &str = "1111111111111111";
        let d = tmp_root("purge");
        let ui = UiHost::new(d.join("ui"));
        install_for_exe(&ui, "1111aaa", &fake_build(&d, "v1", C), "a0a0a0a", None).unwrap();
        ui.switch_to("1111aaa").unwrap();
        install_for_exe(
            &ui,
            "2222aaa",
            &fake_build(&d, "v2", C),
            "a0a0a0a",
            Some("f1f1f1f"),
        )
        .unwrap();
        ui.switch_to("2222aaa").unwrap();
        assert_eq!(
            ui.store().read_pointer().previous.as_deref(),
            Some("1111aaa")
        );

        let fresh = UiHost::new(d.join("ui"));
        assert_eq!(leave_incompatible_ui(&fresh, C, "f1f1f1f"), ["1111aaa"]);
        let p = fresh.store().read_pointer();
        assert_eq!(p.active.as_deref(), Some("2222aaa"));
        assert_eq!(p.previous, None, "V1 n'est plus la précédente");
        assert_eq!(fresh.store().read_state().activations, ["2222aaa"]);
        assert!(fresh.store().read_state().bad.is_empty(), "pas fautive");
        assert_eq!(fresh.load().hash.as_deref(), Some("2222aaa"));
        let back = fresh.step_back().unwrap();
        assert_eq!(back.source, UiSource::Embedded, "jamais V1");
        assert_eq!(fresh.store().read_pointer().active, None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Relecture N1 : `contract.json` du build qui est un lien : refusé,
    /// version non installée, cible intacte.
    #[test]
    fn linked_contract_file_is_refused() {
        const C: &str = "1111111111111111";
        let d = tmp_root("stamp-link");
        let b = fake_build(&d, "a", C);
        let target = d.join("cible.json");
        std::fs::write(&target, "{}").unwrap();
        std::fs::remove_file(b.join(UI_CONTRACT_FILE)).unwrap();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&target, b.join(UI_CONTRACT_FILE));
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&target, b.join(UI_CONTRACT_FILE));
        if linked.is_err() {
            eprintln!("liens symboliques non permis : test sauté");
            let _ = std::fs::remove_dir_all(&d);
            return;
        }
        let err = stamp_ui_exe(&b, EXE, None).unwrap_err();
        assert!(err.to_string().contains("lien refusé"), "{err}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{}");
        // Build sur place (`<hash>.tmp`) avec ce lien : installation refusée.
        let ui = UiHost::new(d.join("ui"));
        let tmp = d.join("ui").join("aaaaaaa.tmp");
        std::fs::create_dir_all(d.join("ui")).unwrap();
        std::fs::rename(&b, &tmp).unwrap();
        assert!(install_for_exe(&ui, "aaaaaaa", &tmp, EXE, None).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{}");
        assert!(ui.store().load_version("aaaaaaa").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Relecture N2 : exe sans commit connu : `/ameliorer` refusé.
    #[test]
    fn improve_refused_without_build_commit() {
        assert!(improve_refused_for_commit("unknown")
            .unwrap()
            .contains("sans commit connu"));
        assert_eq!(improve_refused_for_commit("e0e0e0e"), None);
        assert_eq!(
            improve_refused_for_commit("e0e0e0e0123456789abcdef0123456789abcdef0"),
            None
        );
    }

    /// Plus de versions incompatibles que l'ancienne borne (KEEP_RECENT + 2)
    /// : toutes sont quittées, aucune ne reste servie.
    #[test]
    fn long_chain_of_foreign_versions_is_fully_left() {
        const C: &str = "1111111111111111";
        let d = tmp_root("leave-chain");
        let ui = UiHost::new(d.join("ui"));
        let hashes: Vec<String> = (0..12).map(|i| format!("{i:07x}")).collect();
        for h in &hashes {
            install_for_exe(&ui, h, &fake_build(&d, h, C), "f1f1f1f", None).unwrap();
            ui.switch_to(h).unwrap();
        }
        let fresh = UiHost::new(d.join("ui"));
        let left = leave_incompatible_ui(&fresh, C, EXE);
        assert!(left.len() >= crate::ui::KEEP_RECENT + 3, "{left:?}");
        assert_eq!(fresh.store().read_pointer().active, None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Le commit d'exe est ajouté à `contract.json` sans perdre les autres
    /// clés, avant le manifeste : la version installée se vérifie, et une
    /// retouche de la clé casse la vérification.
    #[test]
    fn exe_stamp_keeps_contract_and_is_in_manifest() {
        const C: &str = "1111111111111111";
        let d = tmp_root("stamp");
        let b = fake_build(&d, "a", C);
        stamp_ui_exe(&b, EXE, None).unwrap();
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(b.join(UI_CONTRACT_FILE)).unwrap()).unwrap();
        assert_eq!(v["contract"], C);
        assert_eq!(v["commit"], "a");
        assert_eq!(v[UI_EXE_KEY], EXE);
        // Clé `exe` déjà écrite par le build (session) : remplacée.
        let forged = serde_json::json!({ "contract": C, "exe": EXE }).to_string();
        std::fs::write(b.join(UI_CONTRACT_FILE), &forged).unwrap();
        let ui = UiHost::new(d.join("ui"));
        install_for_exe(&ui, "aaaaaaa", &b, "f1f1f1f", None).unwrap();
        let dir = ui.store().version_dir("aaaaaaa");
        assert_eq!(ui_exe_commit(&dir).as_deref(), Some("f1f1f1f"));
        assert!(ui.store().load_version("aaaaaaa").is_ok());
        std::fs::write(dir.join(UI_CONTRACT_FILE), &forged).unwrap();
        assert!(ui.store().load_version("aaaaaaa").is_err(), "manifeste");
        // Sans `contract.json` : créé, contrat retrouvé dans les scripts.
        let b2 = fake_build(&d, "b", C);
        std::fs::remove_file(b2.join(UI_CONTRACT_FILE)).unwrap();
        stamp_ui_exe(&b2, EXE, None).unwrap();
        assert_eq!(ui_exe_commit(&b2).as_deref(), Some(EXE));
        assert_eq!(ui_incompatibility(&b2, C, EXE), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Exe remplacé sur disque (taille ou date), ou absent : signalé.
    #[test]
    fn replaced_exe_is_detected() {
        let d = tmp_root("exe-stamp");
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("orchestrator.exe");
        std::fs::write(&exe, b"ancien exe").unwrap();
        let stamp = ExeStamp::of(&exe).unwrap();
        assert_eq!(stamp.replaced(), None);
        std::fs::write(&exe, b"nouvel exe, plus long").unwrap();
        let why = stamp.replaced().expect("remplacé");
        assert!(why.contains("remplacé"), "{why}");
        // Même taille, date différente.
        std::fs::write(&exe, b"ancien exe").unwrap();
        let f = std::fs::File::options().write(true).open(&exe).unwrap();
        f.set_modified(stamp.modified.unwrap() + Duration::from_secs(60))
            .unwrap();
        drop(f);
        assert!(stamp.replaced().is_some());
        std::fs::remove_file(&exe).unwrap();
        assert!(stamp.replaced().unwrap().contains("introuvable"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// J16 (demande de A) : une note émise avant le premier tour
    /// (`improve.preparing`) arrive dans le fil du cycle en cours, dont la
    /// conversation est ouverte par `improve_start` avant le lancement du
    /// cycle ; jamais dans celui d'un cycle précédent, même entre la fin de
    /// l'un et le début de l'autre, ni pendant un retour arrière.
    #[tokio::test]
    async fn notes_go_to_the_active_cycle_only() {
        let state = AppState::new(std::env::temp_dir());
        let slot: Mutex<Option<SessionKey>> = Mutex::new(None);
        let tmp = std::env::temp_dir();
        let codes = |k: &SessionKey| -> Vec<String> {
            state
                .improve_get(k)
                .unwrap()
                .outlet
                .events()
                .into_iter()
                .filter_map(|e| match e.body {
                    super::super::events::EventBody::Notice { code, .. } => Some(code),
                    _ => None,
                })
                .collect()
        };
        // Cycle 1 : conversation ouverte, puis note de préparation.
        let k1 = SessionKey("11111111-2222-4333-8444-555555555551".into());
        begin_conversation(&state, &slot, &k1, &tmp, Some(vec!["auto/vieux".into()]));
        assert!(note_into(
            &state,
            &slot,
            NoticeLevel::Info,
            "improve.preparing",
            "1"
        ));
        assert_eq!(codes(&k1), vec![IMPROVE_UNMERGED, "improve.preparing"]);
        // Nouveau cycle (`try_begin` remet la clé à `None`) : rien ne part
        // vers le cycle 1 (retour arrière : journal de l'app seul).
        *slot.lock().unwrap() = None;
        assert!(!note_into(
            &state,
            &slot,
            NoticeLevel::Info,
            "improve.preparing",
            "x"
        ));
        let k2 = SessionKey("11111111-2222-4333-8444-555555555552".into());
        begin_conversation(&state, &slot, &k2, &tmp, None);
        assert!(note_into(
            &state,
            &slot,
            NoticeLevel::Info,
            "improve.preparing",
            "2"
        ));
        assert_eq!(codes(&k2), vec!["improve.preparing"]);
        assert_eq!(codes(&k1).len(), 2, "cycle 1 inchangé");
        // Conversation libérée : la note ne recrée rien.
        assert!(state.dismiss_improve(&k2).await);
        assert!(!note_into(
            &state,
            &slot,
            NoticeLevel::Info,
            "improve.preparing",
            "3"
        ));
        assert!(state.improve_get(&k2).is_none());
    }

    /// `improve_dismiss` comparé au cycle actif (`Improver::session`).
    #[test]
    fn dismiss_refused_for_the_running_cycle_only() {
        let a = SessionKey("a".into());
        assert!(dismiss_allowed(false, None, "a").is_ok());
        assert!(dismiss_allowed(false, Some(&a), "a").is_ok(), "cycle fini");
        assert!(dismiss_allowed(true, Some(&a), "a").is_err());
        assert!(
            dismiss_allowed(true, Some(&a), "b").is_ok(),
            "ancien onglet"
        );
        assert!(
            dismiss_allowed(true, None, "a").is_err(),
            "cycle sans clé : prudence"
        );
    }

    /// Point 5 : reprise sans transcript → nouveau départ, consigne redonnée.
    #[test]
    fn resume_falls_back_without_transcript() {
        let root = std::env::temp_dir().join(format!("orch-j16-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cwd = std::path::Path::new(r"C:\x\orchestrator\work\auto\demo");
        let id = "11111111-2222-4333-8444-555555555555";
        assert!(
            can_resume(None, cwd, id),
            "racine inconnue : reprise tentée"
        );
        assert!(!can_resume(Some(&root), cwd, id));
        let dir = root.join(crate::sessions::paths::encode_project_dir(
            r"C:\x\orchestrator\work\auto\demo",
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{id}.jsonl")), "{}\n").unwrap();
        assert!(can_resume(Some(&root), cwd, id));
        let m = fresh_turn_message("CONSIGNE", "corrige");
        assert!(m.starts_with("CONSIGNE") && m.ends_with("corrige"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn contract_file_is_read_first() {
        let d = std::env::temp_dir().join(format!("orch-contract-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("assets")).unwrap();
        // Scripts avec l'empreinte A, contract.json avec B : le fichier gagne.
        std::fs::write(d.join("assets/i.js"), "Ze=`aaaaaaaaaaaaaaaa`").unwrap();
        std::fs::write(
            d.join("contract.json"),
            r#"{"contract":"bbbbbbbbbbbbbbbb","commit":"1234567"}"#,
        )
        .unwrap();
        assert!(ui_contract_matches(&d, "bbbbbbbbbbbbbbbb"));
        assert!(!ui_contract_matches(&d, "aaaaaaaaaaaaaaaa"));
        // Fichier illisible : repli sur les scripts.
        std::fs::write(d.join("contract.json"), "pas du json").unwrap();
        assert!(ui_contract_matches(&d, "aaaaaaaaaaaaaaaa"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn orphan_build_locks_are_cleared() {
        let d = std::env::temp_dir().join(format!("orch-locks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("abc1234.lock"), "").unwrap();
        std::fs::write(d.join("pas-un-hash.lock"), "").unwrap();
        std::fs::create_dir_all(d.join("def5678.lock")).unwrap();
        assert_eq!(clear_orphan_build_locks(&d), 1);
        assert!(!d.join("abc1234.lock").exists());
        assert!(d.join("pas-un-hash.lock").exists());
        assert!(d.join("def5678.lock").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
