//! Formulaires sur disque (jalon J19, décision 27, choix 8) : un fichier
//! JSON par formulaire, `<dossier>\<session CLI>\<id>.json`, avec
//! `<dossier>` = `%LOCALAPPDATA%\orchestrator\formulaires` dans l'app
//! ([`default_dir`]) et un dossier de test ailleurs (`SessionConfig::
//! forms_dir`). Écrit à chaque changement (`state::forms::FormRecord`), en
//! remplaçant le fichier d'un coup (fichier temporaire puis renommage) ;
//! gardé [`KEEP`] (30 jours) ; relu à la reprise (`--resume`) pour
//! réafficher les formulaires interrompus.
//!
//! Les écritures passent par une tâche unique, dans l'ordre : deux états
//! successifs d'un même formulaire ne s'inversent pas.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use tokio::sync::mpsc;

use crate::state::forms::FormRecord;

/// Durée de garde des fichiers.
pub const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Nom du sous-dossier sous `%LOCALAPPDATA%\orchestrator`.
pub const DIR_NAME: &str = "formulaires";

/// `%LOCALAPPDATA%\orchestrator\formulaires` ; `None` sans `LOCALAPPDATA`.
pub fn default_dir() -> Option<PathBuf> {
    crate::selfupdate::data_dir().map(|d| d.join(DIR_NAME))
}

/// Composant de chemin sûr : `session_id` du CLI (UUID) ou id `f…`. Rien
/// d'autre n'est écrit (pas de `..`, de séparateur ni de nom réservé).
pub fn safe_component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Fichier d'un formulaire ; `None` si un composant n'est pas sûr.
pub fn record_path(dir: &Path, cli_session: &str, form_id: &str) -> Option<PathBuf> {
    (safe_component(cli_session) && safe_component(form_id))
        .then(|| dir.join(cli_session).join(format!("{form_id}.json")))
}

/// Écrit `bytes` dans `path` d'un coup (temporaire puis renommage).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Formulaires écrits pour la conversation `cli_session`, dans l'ordre de
/// leurs ids (`f1`, `f2`…). Fichiers illisibles ignorés (journalisés).
pub fn load(dir: &Path, cli_session: &str) -> Vec<FormRecord> {
    if !safe_component(cli_session) {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir.join(cli_session)) else {
        return Vec::new();
    };
    let mut out: Vec<FormRecord> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| {
            let bytes = std::fs::read(&p)
                .map_err(|e| tracing::warn!(path = %p.display(), "formulaire illisible : {e}"))
                .ok()?;
            serde_json::from_slice::<FormRecord>(&bytes)
                .map_err(|e| tracing::warn!(path = %p.display(), "formulaire illisible : {e}"))
                .ok()
        })
        .collect();
    out.sort_by_key(|r| {
        r.form
            .id
            .strip_prefix('f')
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(u64::MAX)
    });
    out
}

/// Supprime les fichiers de formulaire modifiés il y a plus de `keep`, puis
/// les dossiers de conversation vides. Rend le nombre de fichiers retirés.
pub fn purge(dir: &Path, keep: Duration, now: SystemTime) -> usize {
    let Ok(sessions) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for s in sessions.flatten() {
        let sdir = s.path();
        if !sdir.is_dir() {
            continue;
        }
        if let Ok(files) = std::fs::read_dir(&sdir) {
            for f in files.flatten() {
                let p = f.path();
                let old = f
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| now.duration_since(t).ok())
                    .is_some_and(|age| age > keep);
                let ours = p.extension().is_some_and(|x| x == "json" || x == "tmp");
                if old && ours && std::fs::remove_file(&p).is_ok() {
                    n += 1;
                }
            }
        }
        // Vide : retiré (échoue sans bruit sinon).
        let _ = std::fs::remove_dir(&sdir);
    }
    n
}

/// Dossiers déjà purgés par ce processus.
static PURGED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// Purge de `dir` une fois par processus, en tâche de fond.
pub fn purge_once(dir: &Path) {
    {
        let mut g = PURGED.lock().unwrap();
        if !g.get_or_insert_with(HashSet::new).insert(dir.to_path_buf()) {
            return;
        }
    }
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let n = purge(&dir, KEEP, SystemTime::now());
        if n > 0 {
            tracing::info!(dir = %dir.display(), n, "formulaires de plus de 30 jours retirés");
        }
    });
}

/// Écrivain des formulaires d'une session (tâche unique, dans l'ordre).
pub struct FormsStore {
    dir: PathBuf,
    tx: mpsc::UnboundedSender<(PathBuf, Vec<u8>)>,
}

impl FormsStore {
    /// Lance la tâche d'écriture (runtime tokio requis).
    pub fn spawn(dir: PathBuf) -> FormsStore {
        let (tx, mut rx) = mpsc::unbounded_channel::<(PathBuf, Vec<u8>)>();
        tokio::spawn(async move {
            while let Some((path, bytes)) = rx.recv().await {
                let p = path.clone();
                let res = tokio::task::spawn_blocking(move || write_atomic(&p, &bytes)).await;
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        tracing::warn!(path = %path.display(), "formulaire non écrit : {e}")
                    }
                    Err(e) => tracing::warn!(path = %path.display(), "écriture interrompue : {e}"),
                }
            }
        });
        FormsStore { dir, tx }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Met l'écriture de `record` en file.
    pub fn save(&self, record: &FormRecord) {
        let Some(path) = record_path(&self.dir, &record.cli_session, &record.form.id) else {
            tracing::warn!(
                session = %record.cli_session,
                form = %record.form.id,
                "formulaire non écrit : nom de dossier ou de fichier refusé"
            );
            return;
        };
        match serde_json::to_vec(record) {
            Ok(bytes) => {
                let _ = self.tx.send((path, bytes));
            }
            Err(e) => tracing::warn!(form = %record.form.id, "formulaire non sérialisé : {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::events::{FormView, ThreadId};

    fn record(session: &str, id: &str) -> FormRecord {
        FormRecord {
            format: crate::state::forms::RECORD_FORMAT,
            cli_session: session.into(),
            saved_at: 1,
            form: FormView {
                id: id.into(),
                titre: "T".into(),
                thread: ThreadId::main(),
                tool_use_id: None,
                opened_at: 0,
                questions: vec![],
            },
            answers: vec![],
            messages: vec![],
            acks: vec![],
            notes: vec![],
            finished: false,
            orphan_of: None,
            interrupted: false,
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "orch-forms-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn paths_are_checked() {
        let d = Path::new("x");
        assert!(record_path(d, "abc-123", "f1").is_some());
        for bad in ["..", "a/b", "a\\b", "", "c:", "a b"] {
            assert!(record_path(d, bad, "f1").is_none(), "{bad}");
            assert!(record_path(d, "s", bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn write_load_in_id_order() {
        let d = tmp("load");
        for id in ["f10", "f2", "f1"] {
            let r = record("sess-1", id);
            let p = record_path(&d, "sess-1", id).unwrap();
            write_atomic(&p, &serde_json::to_vec(&r).unwrap()).unwrap();
        }
        std::fs::write(d.join("sess-1").join("f3.json"), b"{pas du json").unwrap();
        let got: Vec<String> = load(&d, "sess-1").into_iter().map(|r| r.form.id).collect();
        assert_eq!(got, ["f1", "f2", "f10"]);
        assert!(load(&d, "autre").is_empty());
        assert!(load(&d, "..").is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn purge_removes_old_files_and_empty_dirs() {
        let d = tmp("purge");
        let p = record_path(&d, "old", "f1").unwrap();
        write_atomic(&p, b"{}").unwrap();
        let q = record_path(&d, "new", "f1").unwrap();
        write_atomic(&q, b"{}").unwrap();
        // « Maintenant » 31 jours plus tard : tout est vieux.
        let later = SystemTime::now() + KEEP + Duration::from_secs(24 * 3600);
        assert_eq!(purge(&d, KEEP, SystemTime::now()), 0);
        assert!(p.exists() && q.exists());
        assert_eq!(purge(&d, KEEP, later), 2);
        assert!(!d.join("old").exists() && !d.join("new").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
