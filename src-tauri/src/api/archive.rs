//! J21 (décision 30) : commandes de l'archivage des fils des anciens
//! sous-agents (`crate::archive`). Toujours à la demande de l'utilisateur
//! (sélecteur de sessions), jamais automatique.
//!
//! - `session_footprint(cwd, open_sessions)` : tailles par session (fil
//!   principal, sous-agents, résultats d'outils, archivable, archivé), date
//!   de purge estimée du CLI (`cleanupPeriodDays`, lu sans être modifié) ;
//! - `archive_subagents(cwd, session_id, open_sessions)` ;
//! - `restore_archive(cwd, session_id)` ;
//! - `clear_archives(cwd)` : archives d'un projet, ou de tous (`null`) ;
//! - `archived_threads(cwd, session_id)` : `toolUseId` des agents dont le
//!   fil manque (« fil archivé » dans la colonne des agents).
//!
//! `open_sessions` : `session_id` du CLI des onglets ouverts (refus de les
//! archiver). Hors de l'hôte de sessions (`HOST_FILES`) : ne change pas
//! `host_fp`.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::commands::AppState;
use super::types::CoreError;
use crate::archive::{self, ArchiveError, Roots};

/// Onglets ouverts (donnés par l'interface) et sessions vivantes de cette
/// app reprises par `--resume` (dont les tours d'un cycle d'amélioration).
/// Limite : les sessions de l'hôte ou d'une autre instance ne sont pas
/// listées ; la règle des 10 min les protège tant qu'elles écrivent.
fn open_with_live(state: &AppState, mut open: Vec<String>) -> Vec<String> {
    if let Ok(map) = state.sessions.lock() {
        for s in map.values() {
            if s.is_running() {
                if let Some(id) = &s.resumed_from {
                    open.push(id.clone());
                }
            }
        }
    }
    open
}

/// Empreinte disque d'une session (entrée de [`ProjectFootprint`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionFootprint {
    pub session_id: String,
    /// Fil principal `<session>.jsonl` (0 s'il a été purgé).
    #[ts(type = "number")]
    pub main_bytes: u64,
    /// Fils d'agents présents `subagents/agent-*.jsonl`.
    #[ts(type = "number")]
    pub subagents_bytes: u64,
    pub agents: u32,
    /// `tool-results/` (tous les fichiers).
    #[ts(type = "number")]
    pub tool_results_bytes: u64,
    /// Fils archivables maintenant (terminés, plus vieux que 7 jours).
    #[ts(type = "number")]
    pub archivable_bytes: u64,
    pub archivable_agents: u32,
    /// Taille d'origine des fichiers déjà archivés.
    #[ts(type = "number")]
    pub archived_bytes: u64,
    pub archived_agents: u32,
    /// Taille des zip de la session.
    #[ts(type = "number")]
    pub archive_bytes: u64,
    pub archives: u32,
    /// Archives vérifiées dont la suppression des originaux n'a pas abouti :
    /// « à terminer » (bouton d'archivage) ou à restaurer.
    pub pending_archives: u32,
    /// Date (ms) à partir de laquelle Claude Code risque de purger la session
    /// (date du fil principal + `cleanupPeriodDays`).
    #[ts(type = "number | null")]
    pub purge_at: Option<u64>,
    /// Raison pour laquelle l'archivage est refusé maintenant (session
    /// ouverte, vivante, modifiée depuis moins de 10 min).
    pub blocked: Option<String>,
}

/// Réponse de `session_footprint`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectFootprint {
    pub sessions: Vec<SessionFootprint>,
    /// `cleanupPeriodDays` du CLI (30 si absent des réglages).
    pub cleanup_period_days: u32,
    /// Vrai si la valeur vient des réglages de l'utilisateur.
    pub cleanup_from_settings: bool,
    /// Taille des archives terminées (supprimées par « Vider les archives »)
    /// du projet et de tous les projets.
    #[ts(type = "number")]
    pub project_archive_bytes: u64,
    #[ts(type = "number")]
    pub all_archive_bytes: u64,
    /// Archives « à terminer » (`verified`) de tous les projets : pas
    /// supprimées par « Vider les archives ».
    #[ts(type = "number")]
    pub pending_archive_bytes: u64,
}

/// Réponse de `archive_subagents`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArchiveReport {
    pub agents: u32,
    pub tool_results: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    #[ts(type = "number")]
    pub zip_bytes: u64,
}

/// Réponse de `restore_archive`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RestoreReport {
    pub archives: u32,
    pub files: u32,
    #[ts(type = "number")]
    pub bytes: u64,
}

/// Réponse de `clear_archives`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ClearReport {
    pub archives: u32,
    #[ts(type = "number")]
    pub bytes: u64,
}

fn to_core(e: ArchiveError) -> CoreError {
    match e {
        ArchiveError::Refused(m) => CoreError::InvalidArgument(m),
        ArchiveError::Io(m) => CoreError::Io(m),
    }
}

fn roots() -> Result<Roots, CoreError> {
    Roots::system()
        .ok_or_else(|| CoreError::Io("dossier de Claude Code ou de l'app introuvable".into()))
}

/// Exécute `f` hors du fil de l'interface, une opération à la fois.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce(&Roots) -> archive::Res<T> + Send + 'static,
) -> Result<T, CoreError> {
    let roots = roots()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _g = archive::LOCK.lock().unwrap_or_else(|e| e.into_inner());
        f(&roots)
    })
    .await
    .map_err(|e| CoreError::Io(format!("tâche d'archivage : {e}")))?
    .map_err(to_core)
}

/// Empreinte de toutes les sessions d'un projet (voir [`archive::project_footprint`]).
pub fn footprint_of(roots: &Roots, cwd: &str, open: &[String]) -> archive::Res<ProjectFootprint> {
    let days = archive::cleanup_period_days(&roots.config);
    let period = days.unwrap_or(archive::DEFAULT_CLEANUP_DAYS);
    let sessions = archive::project_footprint(roots, cwd, open, period)?;
    let project = archive::project_dir(roots, cwd).ok().map(|(n, _)| n);
    Ok(ProjectFootprint {
        sessions: sessions
            .into_iter()
            .map(|f| SessionFootprint {
                session_id: f.session_id,
                main_bytes: f.main_bytes,
                subagents_bytes: f.subagents_bytes,
                agents: f.agents,
                tool_results_bytes: f.tool_results_bytes,
                archivable_bytes: f.archivable_bytes,
                archivable_agents: f.archivable_agents,
                archived_bytes: f.archived_bytes,
                archived_agents: f.archived_agents,
                archive_bytes: f.archive_bytes,
                archives: f.archives,
                pending_archives: f.pending_archives,
                purge_at: f.purge_at,
                blocked: f.blocked,
            })
            .collect(),
        cleanup_period_days: period,
        cleanup_from_settings: days.is_some(),
        project_archive_bytes: project
            .map(|p| archive::archives_bytes(roots, Some(&p)))
            .unwrap_or(0),
        all_archive_bytes: archive::archives_bytes(roots, None),
        pending_archive_bytes: archive::pending_bytes(roots, None),
    })
}

#[tauri::command]
pub async fn session_footprint(
    state: tauri::State<'_, AppState>,
    cwd: String,
    open_sessions: Vec<String>,
) -> Result<ProjectFootprint, CoreError> {
    let open_sessions = open_with_live(&state, open_sessions);
    blocking(move |r| footprint_of(r, &cwd, &open_sessions)).await
}

#[tauri::command]
pub async fn archive_subagents(
    state: tauri::State<'_, AppState>,
    cwd: String,
    session_id: String,
    open_sessions: Vec<String>,
) -> Result<ArchiveReport, CoreError> {
    let open_sessions = open_with_live(&state, open_sessions);
    blocking(move |r| {
        archive::mover::archive(r, &cwd, &session_id, &open_sessions).map(|a| ArchiveReport {
            agents: a.agents,
            tool_results: a.tool_results,
            bytes: a.bytes,
            zip_bytes: a.zip_bytes,
        })
    })
    .await
}

#[tauri::command]
pub async fn restore_archive(cwd: String, session_id: String) -> Result<RestoreReport, CoreError> {
    blocking(move |r| {
        archive::mover::restore(r, &cwd, &session_id).map(|x| RestoreReport {
            archives: x.archives,
            files: x.files,
            bytes: x.bytes,
        })
    })
    .await
}

#[tauri::command]
pub async fn clear_archives(cwd: Option<String>) -> Result<ClearReport, CoreError> {
    blocking(move |r| {
        archive::clear(r, cwd.as_deref()).map(|c| ClearReport {
            archives: c.archives,
            bytes: c.bytes,
        })
    })
    .await
}

#[tauri::command]
pub async fn archived_threads(cwd: String, session_id: String) -> Result<Vec<String>, CoreError> {
    blocking(move |r| archive::archived_threads(r, &cwd, &session_id)).await
}
