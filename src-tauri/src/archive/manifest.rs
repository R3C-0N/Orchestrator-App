//! Manifeste d'une archive (J21) : `<horodatage>.manifest.json` à côté de
//! `<horodatage>.zip`, dans `archives\<projet encodé>\<session>\`.
//!
//! États, dans l'ordre :
//! - `writing` : zip en cours d'écriture, originaux intacts. Interrompu :
//!   annulé (zip partiel et manifeste supprimés) ;
//! - `verified` : zip écrit, relu et vérifié (CRC-32, SHA-256) ; les
//!   originaux sont en cours de suppression. Interrompu : la suppression est
//!   terminée pour chaque original encore identique (taille, SHA-256) ;
//! - `done` : archive complète, originaux supprimés ;
//! - `restoring` : restauration en cours. Interrompue : reprise (fichiers
//!   déjà en place et identiques gardés, les autres extraits).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Version du format du manifeste.
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveState {
    Writing,
    Verified,
    Done,
    Restoring,
}

/// Un fichier archivé.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// Chemin relatif au dossier de la session (`subagents/agent-<id>.jsonl`
    /// ou `tool-results/<nom>.txt`), séparateur `/` ; nom de l'entrée du zip.
    pub path: String,
    pub size: u64,
    /// SHA-256 du contenu, en hexadécimal minuscule.
    pub sha256: String,
    pub crc32: u32,
    /// Date de modification d'origine (secondes et nanosecondes Unix),
    /// remise à l'identique à la restauration.
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub state: ArchiveState,
    /// UUID de la session.
    pub session_id: String,
    /// Nom du dossier du projet sous `~/.claude/projects`.
    pub project_dir: String,
    /// Nom du zip (`<horodatage>.zip`), dans le même dossier.
    pub zip: String,
    /// Création de l'archive (ms Unix).
    pub created_ms: u64,
    /// Taille du zip (0 tant qu'il n'est pas écrit).
    pub zip_bytes: u64,
    /// SHA-256 du zip une fois vérifié (vide avant) : revérifié juste avant
    /// la suppression des originaux.
    #[serde(default)]
    pub zip_sha256: String,
    pub files: Vec<ManifestFile>,
}

impl Manifest {
    /// Taille d'origine des fichiers archivés.
    pub fn original_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Nombre de fils d'agents archivés.
    pub fn agents(&self) -> u32 {
        self.files
            .iter()
            .filter(|f| f.path.starts_with("subagents/"))
            .count() as u32
    }
}

/// Suffixe des manifestes.
pub const MANIFEST_SUFFIX: &str = ".manifest.json";

/// Écrit le manifeste (fichier temporaire, puis renommage).
pub fn write(path: &Path, m: &Manifest) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(m).map_err(std::io::Error::other)?;
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// Lit un manifeste ; version inconnue : erreur.
pub fn read(path: &Path) -> std::io::Result<Manifest> {
    let bytes = std::fs::read(path)?;
    let m: Manifest = serde_json::from_slice(&bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if m.version != MANIFEST_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("manifeste en version {}", m.version),
        ));
    }
    Ok(m)
}

/// Manifestes d'un dossier de session d'archives, du plus ancien au plus
/// récent (ordre des noms = ordre des horodatages).
pub fn list(dir: &Path) -> Vec<(PathBuf, Manifest)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(MANIFEST_SUFFIX))
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|p| match read(&p) {
            Ok(m) => Some((p, m)),
            Err(e) => {
                tracing::warn!("manifeste illisible {} : {e}", p.display());
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_roundtrip() {
        let dir = std::env::temp_dir().join(format!("orch-j21-man-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let m = Manifest {
            version: MANIFEST_VERSION,
            state: ArchiveState::Verified,
            session_id: "11111111-2222-4333-8444-555555555555".into(),
            project_dir: "C--x".into(),
            zip: "20261201T120000Z.zip".into(),
            created_ms: 1,
            zip_bytes: 10,
            zip_sha256: String::new(),
            files: vec![ManifestFile {
                path: "subagents/agent-a1.jsonl".into(),
                size: 3,
                sha256: "ab".into(),
                crc32: 7,
                mtime_secs: 5,
                mtime_nanos: 6,
            }],
        };
        let p = dir.join(format!("20261201T120000Z{MANIFEST_SUFFIX}"));
        write(&p, &m).unwrap();
        assert_eq!(read(&p).unwrap(), m);
        assert!(std::fs::read_to_string(&p)
            .unwrap()
            .contains("\"verified\""));
        assert_eq!(list(&dir).len(), 1);
        assert_eq!(m.agents(), 1);
        assert_eq!(m.original_bytes(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
