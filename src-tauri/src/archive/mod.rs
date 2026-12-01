//! Archivage des fils des anciens sous-agents (J21, décision 30).
//!
//! **Première écriture de l'app sous `~/.claude`** (jusqu'ici lecture
//! seule, `sessions::paths`) : toujours à la demande de l'utilisateur
//! (bouton du sélecteur de sessions, confirmation), jamais automatique.
//!
//! Ce qui est archivé, pour une session : les fils
//! `<session>/subagents/agent-<id>.jsonl` des agents terminés (`.meta.json`
//! avec `finished: true`) dont le fil n'a pas été modifié depuis 7 jours,
//! et les `<session>/tool-results/*.txt` cités seulement par ces fils (ni
//! par le fil principal, ni par un fil restant). Le fil principal et les
//! `.meta.json` restent : la session se reprend, la colonne des agents
//! garde chaque agent (essai de J21 : `--resume` fonctionne sans le fil ;
//! un `SendMessage` vers l'agent échoue proprement, « No transcript found
//! for agent ID »).
//!
//! Où : `%LOCALAPPDATA%\orchestrator\archives\<projet encodé>\<session>\
//! <horodatage>.zip` et `<horodatage>.manifest.json` (états et
//! reprise : [`manifest`]). Les archives sont gardées jusqu'à « Vider les
//! archives » ; « Restaurer » remet les fichiers à l'identique (octets et
//! dates de modification) et supprime l'archive.
//!
//! Garde-fous ([`guard`]) : UUID de session ; dossiers canonisés sous
//! `~/.claude/projects` et sous la racine des archives, liens et jonctions
//! refusés ; noms `agent-[a-z0-9]+` ; refus si la session est ouverte dans
//! un onglet (liste donnée par l'interface), vivante dans un processus du
//! CLI (`~/.claude/sessions/<pid>.json`), ou si un de ses fichiers a été
//! modifié depuis moins de 10 min ; zip écrit, relu et vérifié (CRC-32,
//! SHA-256) avant toute suppression ; archivage interrompu repris au
//! démarrage ([`recover`]).
//!
//! Hors de l'hôte de sessions (`HOST_FILES` de `build.rs`) : ne change pas
//! `host_fp`. Aucune dépendance ajoutée (zip maison, [`zip`]).

pub mod guard;
pub mod manifest;
pub mod mover;
pub mod zip;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::sessions::paths::{find_project_dir, is_session_id};
use manifest::{ArchiveState, Manifest};

/// Délai de purge par défaut du CLI (`cleanupPeriodDays`), en jours.
pub const DEFAULT_CLEANUP_DAYS: u32 = 30;

/// Une seule opération d'archivage à la fois (commandes et reprise au
/// démarrage).
pub static LOCK: Mutex<()> = Mutex::new(());

/// Erreur d'une opération : refus (garde-fou, rien n'a été touché) ou
/// entrée/sortie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveError {
    Refused(String),
    Io(String),
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArchiveError::Refused(m) | ArchiveError::Io(m) => f.write_str(m),
        }
    }
}

pub type Res<T> = Result<T, ArchiveError>;

pub(crate) fn refused<T>(m: impl Into<String>) -> Res<T> {
    Err(ArchiveError::Refused(m.into()))
}

pub(crate) fn io_err(ctx: &str, e: impl std::fmt::Display) -> ArchiveError {
    ArchiveError::Io(format!("{ctx} : {e}"))
}

/// Dossiers utilisés ; injectés par les tests (dossiers temporaires).
#[derive(Debug, Clone)]
pub struct Roots {
    /// `~/.claude` (réglages lus en lecture seule).
    pub config: PathBuf,
    /// `~/.claude/projects`.
    pub projects: PathBuf,
    /// `~/.claude/sessions` (sessions vivantes du CLI).
    pub sessions: PathBuf,
    /// `%LOCALAPPDATA%\orchestrator\archives`.
    pub archives: PathBuf,
    /// `%LOCALAPPDATA%\orchestrator\work` : dossiers de travail des cycles
    /// d'amélioration (sessions dédiées), jamais archivés.
    pub app_work: Option<PathBuf>,
}

impl Roots {
    /// Dossiers réels : `CLAUDE_CONFIG_DIR` ou `~/.claude`, et le dossier de
    /// données de l'app.
    pub fn system() -> Option<Roots> {
        let config = crate::sessions::paths::claude_config_dir()?;
        let data = crate::selfupdate::data_dir()?;
        let mut r = Roots::under(config, data.join("archives"));
        r.app_work = Some(data.join("work"));
        Some(r)
    }

    pub fn under(config: PathBuf, archives: PathBuf) -> Roots {
        Roots {
            projects: config.join("projects"),
            sessions: config.join("sessions"),
            config,
            archives,
            app_work: None,
        }
    }

    /// `cwd` est sous le dossier de travail de l'app (cycle d'amélioration).
    pub fn is_app_work(&self, cwd: &str) -> bool {
        let Some(w) = &self.app_work else {
            return false;
        };
        let norm = |p: &str| {
            p.replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        };
        let (c, w) = (norm(cwd), norm(&w.to_string_lossy()));
        c == w || c.starts_with(&format!("{w}\\"))
    }
}

/// Verrou entre processus (deux instances de l'app : exe installé et
/// `tauri dev`, sans instance unique, partagent `%LOCALAPPDATA%`) :
/// `archives\.lock` verrouillé en exclusif (`File::try_lock`) pendant
/// l'archivage, la restauration, le vidage et la reprise. Libéré à la
/// destruction, ou par le système si le processus meurt.
pub struct ProcessLock {
    _file: std::fs::File,
}

impl ProcessLock {
    /// Prend le verrou, ou refuse tout de suite s'il est tenu ailleurs.
    pub fn acquire(roots: &Roots) -> Res<ProcessLock> {
        std::fs::create_dir_all(&roots.archives).map_err(|e| io_err("dossier des archives", e))?;
        let p = roots.archives.join(".lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&p)
            .map_err(|e| io_err("verrou des archives", e))?;
        match file.try_lock() {
            Ok(()) => Ok(ProcessLock { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => refused(
                "une autre instance de l'app archive ou restaure en ce moment : réessayez dans un instant",
            ),
            Err(std::fs::TryLockError::Error(e)) => Err(io_err("verrou des archives", e)),
        }
    }
}

/// Chemins d'une session, vérifiés.
#[derive(Debug, Clone)]
pub struct SessionPaths {
    pub session_id: String,
    /// Dossier de travail donné (pour le refus des cycles d'amélioration).
    pub cwd: String,
    /// Nom du dossier du projet (encodé).
    pub project_name: String,
    /// Dossier du projet (sous `projects`, vérifié : ni lien ni sortie).
    pub project_dir: PathBuf,
    /// `<projet>/<session>` (peut ne pas exister).
    pub session_dir: PathBuf,
    /// `<projet>/<session>.jsonl`.
    pub main: PathBuf,
    /// `archives/<projet>/<session>` (peut ne pas exister).
    pub archive_dir: PathBuf,
}

/// Dossier du projet de `cwd` sous `projects`, vérifié.
pub fn project_dir(roots: &Roots, cwd: &str) -> Res<(String, PathBuf)> {
    let Some(dir) = find_project_dir(&roots.projects, cwd) else {
        return refused(format!("aucun transcript pour {cwd}"));
    };
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_default();
    if !guard::is_project_dir_name(&name) {
        return refused(format!("nom de dossier de projet refusé : {name}"));
    }
    guard::checked_under(&roots.projects, &dir).map_err(ArchiveError::Refused)?;
    Ok((name, dir))
}

/// Chemins de la session `session_id` du projet `cwd`.
pub fn session_paths(roots: &Roots, cwd: &str, session_id: &str) -> Res<SessionPaths> {
    if !is_session_id(session_id) {
        return refused(format!("identifiant de session refusé : {session_id:?}"));
    }
    let (name, dir) = project_dir(roots, cwd)?;
    let session_dir = dir.join(session_id);
    if session_dir.exists() {
        guard::checked_under(&roots.projects, &session_dir).map_err(ArchiveError::Refused)?;
    }
    Ok(SessionPaths {
        session_id: session_id.to_string(),
        cwd: cwd.to_string(),
        main: dir.join(format!("{session_id}.jsonl")),
        session_dir,
        archive_dir: roots.archives.join(&name).join(session_id),
        project_name: name,
        project_dir: dir,
    })
}

/// Raison pour laquelle la session ne peut pas être archivée maintenant
/// (`None` : rien ne s'y oppose).
pub fn blocked(roots: &Roots, sp: &SessionPaths, open: &[String]) -> Option<String> {
    if open.iter().any(|o| o.eq_ignore_ascii_case(&sp.session_id)) {
        return Some("session ouverte dans un onglet".into());
    }
    if roots.is_app_work(&sp.cwd) {
        return Some("session d'un cycle d'amélioration de l'app".into());
    }
    if guard::session_is_live(&roots.sessions, &sp.session_id) {
        return Some("session en cours dans un autre processus de Claude Code".into());
    }
    if sp.main.exists() && guard::age(&sp.main) < guard::QUIET {
        return Some("session modifiée il y a moins de 10 min".into());
    }
    if guard::recently_modified(&sp.session_dir, guard::QUIET) {
        return Some("fichier de la session modifié il y a moins de 10 min".into());
    }
    None
}

/// `cleanupPeriodDays` du CLI, lu dans `settings.json` puis
/// `settings.local.json` (le second l'emporte) ; `None` : absent (défaut
/// [`DEFAULT_CLEANUP_DAYS`]).
pub fn cleanup_period_days(config: &Path) -> Option<u32> {
    let mut found = None;
    for f in ["settings.json", "settings.local.json"] {
        let Some(v) = std::fs::read(config.join(f))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            continue;
        };
        if let Some(d) = v.get("cleanupPeriodDays").and_then(Value::as_u64) {
            found = Some(u32::try_from(d).unwrap_or(u32::MAX));
        }
    }
    found
}

pub(crate) fn ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Fil d'agent archivable : nom `agent-<id>.jsonl` valide, fichier
/// ordinaire, méta `finished: true`, non modifié depuis [`guard::MIN_AGE`].
#[derive(Debug, Clone)]
pub struct AgentThread {
    pub agent_id: String,
    pub path: PathBuf,
    pub size: u64,
}

/// État des fils d'agents d'une session.
#[derive(Debug, Clone, Default)]
pub struct Threads {
    /// Fils présents (tous, archivables ou non) : nombre et taille.
    pub present: u32,
    pub present_bytes: u64,
    /// Fils archivables.
    pub archivable: Vec<AgentThread>,
    /// Méta sans fil (`toolUseId`) : fil archivé ou jamais écrit.
    pub missing_tool_use_ids: Vec<String>,
}

fn meta_of(dir: &Path, id: &str) -> Option<Value> {
    std::fs::read(dir.join(format!("agent-{id}.meta.json")))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
}

/// Lit `<session>/subagents/` (dates, tailles, méta des candidats).
pub fn threads(session_dir: &Path) -> Threads {
    let dir = session_dir.join("subagents");
    let mut t = Threads::default();
    if guard::is_link(&dir) {
        return t;
    }
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return t;
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    names.sort();
    let set: HashSet<&str> = names.iter().map(String::as_str).collect();
    for name in &names {
        if let Some(id) = name
            .strip_prefix("agent-")
            .and_then(|n| n.strip_suffix(".meta.json"))
        {
            if !set.contains(format!("agent-{id}.jsonl").as_str()) {
                if let Some(tu) = meta_of(&dir, id)
                    .and_then(|v| {
                        v.get("toolUseId")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .filter(|t| !t.is_empty())
                {
                    t.missing_tool_use_ids.push(tu);
                }
            }
            continue;
        }
        let Some(id) = name
            .strip_prefix("agent-")
            .and_then(|n| n.strip_suffix(".jsonl"))
        else {
            continue;
        };
        let path = dir.join(name);
        let Ok(m) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        t.present += 1;
        t.present_bytes += m.len();
        if !guard::is_agent_id(id) || !guard::is_plain_file(&path) {
            continue;
        }
        if guard::age(&path) < guard::MIN_AGE {
            continue;
        }
        let finished = meta_of(&dir, id)
            .and_then(|v| v.get("finished").and_then(Value::as_bool))
            .unwrap_or(false);
        if finished {
            t.archivable.push(AgentThread {
                agent_id: id.to_string(),
                path,
                size: m.len(),
            });
        }
    }
    t
}

/// Taille des fichiers d'un dossier (non récursif, liens ignorés).
fn dir_bytes(dir: &Path) -> u64 {
    if guard::is_link(dir) {
        return 0;
    }
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.metadata().ok())
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

/// Empreinte d'une session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Footprint {
    pub session_id: String,
    pub main_bytes: u64,
    pub subagents_bytes: u64,
    pub agents: u32,
    pub tool_results_bytes: u64,
    pub archivable_bytes: u64,
    pub archivable_agents: u32,
    /// Taille d'origine des fichiers archivés (archives terminées).
    pub archived_bytes: u64,
    pub archived_agents: u32,
    /// Taille des zip.
    pub archive_bytes: u64,
    pub archives: u32,
    /// Archives vérifiées dont la suppression des originaux n'a pas abouti
    /// (manifeste `verified`) : « à terminer ».
    pub pending_archives: u32,
    /// Date (ms) à partir de laquelle le CLI risque de purger la session.
    pub purge_at: Option<u64>,
    pub blocked: Option<String>,
}

/// Empreinte de toutes les sessions du projet `cwd` (celles du dossier et
/// celles qui n'ont plus que des archives), de la plus récente à la plus
/// ancienne. `days` : délai de purge du CLI.
pub fn project_footprint(
    roots: &Roots,
    cwd: &str,
    open: &[String],
    days: u32,
) -> Res<Vec<Footprint>> {
    let (name, dir) = project_dir(roots, cwd)?;
    let mut ids: Vec<(u64, String)> = Vec::new();
    let mut seen = HashSet::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let n = e.file_name();
            let Some(id) = n.to_str().and_then(|n| n.strip_suffix(".jsonl")) else {
                continue;
            };
            if is_session_id(id) && seen.insert(id.to_string()) {
                let t = e
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .map(ms)
                    .unwrap_or(0);
                ids.push((t, id.to_string()));
            }
        }
    }
    if let Ok(rd) = std::fs::read_dir(roots.archives.join(&name)) {
        for e in rd.flatten() {
            if let Some(id) = e.file_name().to_str() {
                if is_session_id(id) && seen.insert(id.to_string()) {
                    ids.push((0, id.to_string()));
                }
            }
        }
    }
    ids.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let period = Duration::from_secs(u64::from(days) * 86_400);
    let mut out = Vec::new();
    for (_, id) in ids {
        let sp = session_paths(roots, cwd, &id)?;
        let mut f = Footprint {
            session_id: id.clone(),
            ..Default::default()
        };
        if let Ok(m) = std::fs::metadata(&sp.main) {
            f.main_bytes = m.len();
            f.purge_at = m.modified().ok().map(|t| ms(t + period));
        }
        let th = threads(&sp.session_dir);
        f.agents = th.present;
        f.subagents_bytes = th.present_bytes;
        f.archivable_agents = th.archivable.len() as u32;
        f.archivable_bytes = th.archivable.iter().map(|a| a.size).sum();
        f.tool_results_bytes = dir_bytes(&sp.session_dir.join("tool-results"));
        for (p, m) in manifest::list(&sp.archive_dir) {
            if m.state == ArchiveState::Verified {
                f.pending_archives += 1;
            }
            if matches!(m.state, ArchiveState::Done | ArchiveState::Verified) {
                f.archives += 1;
                f.archived_bytes += m.original_bytes();
                f.archived_agents += m.agents();
                f.archive_bytes += std::fs::metadata(p.with_file_name(&m.zip))
                    .map(|m| m.len())
                    .unwrap_or(0);
            }
        }
        if f.archivable_agents > 0 || f.pending_archives > 0 {
            f.blocked = blocked(roots, &sp, open);
        }
        out.push(f);
    }
    Ok(out)
}

/// `toolUseId` des agents de la session dont le fil manque (archivé ou
/// jamais écrit) : « fil archivé » dans la colonne des agents.
pub fn archived_threads(roots: &Roots, cwd: &str, session_id: &str) -> Res<Vec<String>> {
    let sp = session_paths(roots, cwd, session_id)?;
    Ok(threads(&sp.session_dir).missing_tool_use_ids)
}

/// Taille totale des zip terminés : du projet (`Some(nom encodé)`) ou de
/// tous.
pub fn archives_bytes(roots: &Roots, project: Option<&str>) -> u64 {
    zip_bytes_in(roots, project, ArchiveState::Done)
}

/// Taille des zip « à terminer » (`verified`), que « Vider les archives »
/// ne supprime pas : du projet ou de tous.
pub fn pending_bytes(roots: &Roots, project: Option<&str>) -> u64 {
    zip_bytes_in(roots, project, ArchiveState::Verified)
}

fn zip_bytes_in(roots: &Roots, project: Option<&str>, state: ArchiveState) -> u64 {
    let mut total = 0;
    for_each_manifest(roots, project, |p, m| {
        if m.state == state {
            total += std::fs::metadata(p.with_file_name(&m.zip))
                .map(|m| m.len())
                .unwrap_or(0);
        }
    });
    total
}

/// Parcourt les manifestes de `archives/<projet>/<session>/` (noms
/// vérifiés), d'un projet ou de tous.
pub(crate) fn for_each_manifest(
    roots: &Roots,
    project: Option<&str>,
    mut f: impl FnMut(&Path, &Manifest),
) {
    let projects: Vec<PathBuf> = match project {
        Some(p) => vec![roots.archives.join(p)],
        None => std::fs::read_dir(&roots.archives)
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default(),
    };
    for pd in projects {
        let ok = pd
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(guard::is_project_dir_name);
        if !ok || guard::is_link(&pd) {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&pd) else {
            continue;
        };
        for e in rd.flatten() {
            let sd = e.path();
            let ok = sd
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_session_id);
            if !ok || guard::is_link(&sd) {
                continue;
            }
            for (p, m) in manifest::list(&sd) {
                f(&p, &m);
            }
        }
    }
}

/// Bilan de « Vider les archives ».
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cleared {
    pub archives: u32,
    pub bytes: u64,
}

/// Supprime les archives terminées d'un projet (`cwd`) ou de tous. Les
/// archives en cours (`writing`, `verified`, `restoring`) sont laissées à la
/// reprise.
pub fn clear(roots: &Roots, cwd: Option<&str>) -> Res<Cleared> {
    let project = match cwd {
        Some(c) => {
            let Some(dir) = find_project_dir(&roots.projects, c) else {
                return Ok(Cleared::default());
            };
            let n = dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .unwrap_or_default();
            if !guard::is_project_dir_name(&n) {
                return refused(format!("nom de dossier de projet refusé : {n}"));
            }
            Some(n)
        }
        None => None,
    };
    if !roots.archives.exists() {
        return Ok(Cleared::default());
    }
    let _lock = ProcessLock::acquire(roots)?;
    let mut done = Vec::new();
    for_each_manifest(roots, project.as_deref(), |p, m| {
        if m.state == ArchiveState::Done {
            done.push((p.to_path_buf(), m.zip.clone()));
        }
    });
    let mut c = Cleared::default();
    for (p, zip) in done {
        let z = p.with_file_name(&zip);
        if !zip.ends_with(".zip") || zip.contains(['/', '\\']) {
            continue;
        }
        let size = std::fs::metadata(&z).map(|m| m.len()).unwrap_or(0);
        if z.exists() {
            std::fs::remove_file(&z).map_err(|e| io_err("suppression du zip", e))?;
        }
        std::fs::remove_file(&p).map_err(|e| io_err("suppression du manifeste", e))?;
        c.archives += 1;
        c.bytes += size;
        if let Some(sd) = p.parent() {
            let _ = std::fs::remove_dir(sd);
            if let Some(pd) = sd.parent() {
                let _ = std::fs::remove_dir(pd);
            }
        }
    }
    Ok(c)
}

/// Reprise au démarrage des opérations interrompues (tous les projets).
/// Renvoie le nombre de manifestes traités.
pub fn recover(roots: &Roots) -> usize {
    let Ok(_lock) = ProcessLock::acquire(roots) else {
        tracing::info!("archives : verrou tenu par une autre instance, reprise remise à plus tard");
        return 0;
    };
    let mut pending = Vec::new();
    for_each_manifest(roots, None, |p, m| {
        if m.state != ArchiveState::Done {
            pending.push((p.to_path_buf(), m.clone()));
        }
    });
    let n = pending.len();
    for (p, m) in pending {
        if let Err(e) = mover::recover_one(roots, &p, &m) {
            tracing::warn!("archives : reprise de {} impossible : {e}", p.display());
        }
    }
    n
}

/// Reprise au démarrage, dossiers réels (tâche de fond de `setup`).
pub fn recover_system() {
    let Some(roots) = Roots::system() else {
        return;
    };
    if !roots.archives.exists() {
        return;
    }
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let n = recover(&roots);
    if n > 0 {
        tracing::info!("archives : {n} opération(s) interrompue(s) reprise(s)");
    }
}

#[cfg(test)]
mod tests;
