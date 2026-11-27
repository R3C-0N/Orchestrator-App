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
//! successifs d'un même formulaire ne s'inversent pas. La sérialisation se
//! fait dans cette tâche (hors du verrou du réducteur). Une écriture qui
//! échoue est gardée et retentée au battement des formulaires
//! ([`FormsStore::retry`], toutes les 5 s), sauf si un état plus récent du
//! même formulaire a été mis en file entre-temps. La purge des fichiers de
//! plus de 30 jours est faite au premier lancement d'une session puis au
//! plus une fois par jour ([`purge_if_due`], appelé au battement).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tokio::sync::mpsc;

use crate::state::forms::FormRecord;

/// Durée de garde des fichiers.
pub const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Intervalle entre deux purges d'un même dossier.
pub const PURGE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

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

/// Écrit `bytes` dans `path` d'un coup (temporaire puis renommage). Le
/// dossier de la conversation, retiré entre-temps par une purge (dossier
/// vide), est recréé et l'écriture refaite une fois. En cas d'échec, le
/// temporaire est retiré.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    match write_once(path, bytes) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => write_once(path, bytes),
        r => r,
    }
}

fn write_once(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let res = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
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

/// Dernière purge de chaque dossier par ce processus.
static PURGED: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);

/// Purge de `dir` en tâche de fond si elle n'a pas été faite par ce
/// processus depuis [`PURGE_EVERY`] (premier lancement d'une session, puis
/// battement des formulaires : une fois par jour). Vrai si elle est lancée.
pub fn purge_if_due(dir: &Path) -> bool {
    {
        let mut g = PURGED.lock().unwrap();
        let map = g.get_or_insert_with(HashMap::new);
        if map
            .get(dir)
            .is_some_and(|last| last.elapsed() < PURGE_EVERY)
        {
            return false;
        }
        map.insert(dir.to_path_buf(), Instant::now());
    }
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let n = purge(&dir, KEEP, SystemTime::now());
        if n > 0 {
            tracing::info!(dir = %dir.display(), n, "formulaires de plus de 30 jours retirés");
        }
    });
    true
}

/// Contenu d'une écriture : état à sérialiser (dans la tâche), ou octets
/// d'une écriture échouée, à retenter.
enum Payload {
    Record(Box<FormRecord>),
    Bytes(Vec<u8>),
}

/// Écritures échouées, par fichier : le dernier état voulu.
type Failed = Arc<Mutex<HashMap<PathBuf, Vec<u8>>>>;

/// Écrivain des formulaires d'une session (tâche unique, dans l'ordre).
pub struct FormsStore {
    dir: PathBuf,
    tx: mpsc::UnboundedSender<(PathBuf, Payload)>,
    failed: Failed,
}

impl FormsStore {
    /// Lance la tâche d'écriture (runtime tokio requis).
    pub fn spawn(dir: PathBuf) -> FormsStore {
        let (tx, mut rx) = mpsc::unbounded_channel::<(PathBuf, Payload)>();
        let failed: Failed = Arc::default();
        let failed_task = failed.clone();
        tokio::spawn(async move {
            while let Some((path, payload)) = rx.recv().await {
                let p = path.clone();
                let res = tokio::task::spawn_blocking(move || {
                    let bytes = match payload {
                        Payload::Bytes(b) => b,
                        Payload::Record(r) => match serde_json::to_vec(&r) {
                            Ok(b) => b,
                            Err(e) => {
                                tracing::warn!(form = %r.form.id, "formulaire non sérialisé : {e}");
                                return (Ok(()), None);
                            }
                        },
                    };
                    let res = write_atomic(&p, &bytes);
                    let keep = res.is_err().then_some(bytes);
                    (res, keep)
                })
                .await;
                let mut failed = failed_task.lock().unwrap();
                match res {
                    Ok((Ok(()), _)) => {
                        // Écrit : un échec plus ancien du même fichier est
                        // dépassé.
                        failed.remove(&path);
                    }
                    Ok((Err(e), keep)) => {
                        tracing::warn!(path = %path.display(), "formulaire non écrit (nouvel essai au battement) : {e}");
                        if let Some(bytes) = keep {
                            failed.insert(path, bytes);
                        }
                    }
                    Err(e) => tracing::warn!(path = %path.display(), "écriture interrompue : {e}"),
                }
            }
        });
        FormsStore { dir, tx, failed }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Met l'écriture de `record` en file (sérialisé par la tâche, hors du
    /// verrou de l'appelant).
    pub fn save(&self, record: FormRecord) {
        let Some(path) = record_path(&self.dir, &record.cli_session, &record.form.id) else {
            tracing::warn!(
                session = %record.cli_session,
                form = %record.form.id,
                "formulaire non écrit : nom de dossier ou de fichier refusé"
            );
            return;
        };
        // Un état plus récent remplace l'écriture échouée à retenter.
        self.failed.lock().unwrap().remove(&path);
        let _ = self.tx.send((path, Payload::Record(Box::new(record))));
    }

    /// Battement : remet en file les écritures échouées (dernier état de
    /// chaque fichier). Rend leur nombre.
    pub fn retry(&self) -> usize {
        let failed = std::mem::take(&mut *self.failed.lock().unwrap());
        let n = failed.len();
        for (path, bytes) in failed {
            let _ = self.tx.send((path, Payload::Bytes(bytes)));
        }
        n
    }

    /// Écritures échouées en attente d'un nouvel essai.
    pub fn failed_count(&self) -> usize {
        self.failed.lock().unwrap().len()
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

    /// Dossier de la conversation retiré (purge d'un dossier vide) avant
    /// l'écriture : recréé.
    #[test]
    fn write_recreates_a_removed_folder() {
        let d = tmp("recreate");
        let p = record_path(&d, "s", "f1").unwrap();
        write_atomic(&p, b"{}").unwrap();
        std::fs::remove_file(&p).unwrap();
        std::fs::remove_dir(d.join("s")).unwrap();
        write_atomic(&p, b"{\"a\":1}").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"{\"a\":1}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Écriture impossible (un dossier occupe le nom du fichier) : erreur,
    /// pas de temporaire orphelin ; gardée par l'écrivain et retentée au
    /// battement, où elle aboutit une fois l'obstacle levé.
    #[tokio::test]
    async fn failed_write_is_kept_and_retried() {
        let d = tmp("retry");
        let p = record_path(&d, "s", "f1").unwrap();
        std::fs::create_dir_all(&p).unwrap();
        assert!(write_atomic(&p, b"{}").is_err());
        assert!(!p.with_extension("json.tmp").exists(), "temporaire retiré");

        let store = FormsStore::spawn(d.clone());
        store.save(record("s", "f1"));
        let start = Instant::now();
        while store.failed_count() == 0 {
            assert!(start.elapsed() < Duration::from_secs(10), "échec non gardé");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::fs::remove_dir(&p).unwrap();
        assert_eq!(store.retry(), 1);
        let start = Instant::now();
        while load(&d, "s").is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10), "non retenté");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(store.failed_count(), 0);
        assert_eq!(load(&d, "s")[0].form.id, "f1");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Un état plus récent mis en file remplace l'écriture échouée.
    #[tokio::test]
    async fn newer_save_supersedes_a_failed_write() {
        let d = tmp("supersede");
        let p = record_path(&d, "s", "f1").unwrap();
        std::fs::create_dir_all(&p).unwrap();
        let store = FormsStore::spawn(d.clone());
        store.save(record("s", "f1"));
        let start = Instant::now();
        while store.failed_count() == 0 {
            assert!(start.elapsed() < Duration::from_secs(10), "échec non gardé");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::fs::remove_dir(&p).unwrap();
        let mut newer = record("s", "f1");
        newer.saved_at = 2;
        store.save(newer);
        assert_eq!(store.failed_count(), 0);
        assert_eq!(store.retry(), 0);
        let start = Instant::now();
        while load(&d, "s").is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10), "non écrit");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(load(&d, "s")[0].saved_at, 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Purge : au plus une fois par [`PURGE_EVERY`] et par dossier.
    #[tokio::test]
    async fn purge_is_due_once_a_day() {
        let d = tmp("due");
        assert!(purge_if_due(&d));
        assert!(!purge_if_due(&d));
        // Dernière purge datée d'il y a plus d'un jour (si l'horloge
        // monotone le permet).
        if let Some(old) = Instant::now().checked_sub(PURGE_EVERY + Duration::from_secs(1)) {
            PURGED
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .insert(d.clone(), old);
            assert!(purge_if_due(&d));
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
